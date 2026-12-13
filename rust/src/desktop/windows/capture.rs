//! Windows.Graphics.Capture on one monitor. Frames arrive on a WinRT thread
//! (free-threaded frame pool), are copied to the CPU, scaled to the output
//! size and kept as the "latest frame" for the encoder thread to sample at
//! a constant frame rate.

use super::support::{session_has_property, Monitor};
use crate::desktop::common::bitrate::fit_resolution;
use crate::desktop::common::scale::scale_bgra;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

const PIXEL_FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const POOL_BUFFERS: i32 = 2;

/// State shared between the capture callbacks and the encoder thread.
#[derive(Default)]
pub(crate) struct CaptureShared {
    /// The newest frame, BGRA at the output size, tightly packed.
    /// Shared so the encoder can take it and release the lock at once.
    pub latest: Mutex<Option<Arc<Vec<u8>>>>,
    /// `SystemRelativeTime` of the first frame, in seconds (QPC clock).
    pub first_frame_time: Mutex<Option<f64>>,
    /// The capture item closed (monitor unplugged, session ended by the OS).
    pub closed: AtomicBool,
    /// The last error a frame callback hit, for diagnostics.
    pub error: Mutex<Option<String>>,
}

/// D3D objects used from the frame callback. The device is free-threaded;
/// the immediate context is only touched under the `Mutex` that owns this.
struct Copier {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    direct3d: IDirect3DDevice,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    pool_size: SizeInt32,
    out_w: u32,
    out_h: u32,
    /// Frames closer than this (100 ns units) to the last processed one are
    /// dropped before any copying: the monitor refreshes at 60–144 Hz, the
    /// video only needs `fps`.
    min_interval: i64,
    /// `SystemRelativeTime` of the last processed frame.
    last_processed: Option<i64>,
}

// SAFETY: ID3D11Device and IDirect3DDevice are free-threaded; the immediate
// context is only used while holding the Mutex<Copier>.
unsafe impl Send for Copier {}

/// A running capture; dropping it stops capture.
pub(crate) struct Capture {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    arrived_token: i64,
    closed_token: i64,
    pub width: u32,
    pub height: u32,
}

fn create_device(
    kind: D3D_DRIVER_TYPE,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    // SAFETY: out-pointers are valid Option slots.
    unsafe {
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    match (device, context) {
        (Some(d), Some(c)) => Ok((d, c)),
        _ => Err(windows::core::Error::from(
            windows::Win32::Foundation::E_FAIL,
        )),
    }
}

impl Capture {
    /// Prepares capturing `monitor`; frames flow after [`Capture::begin`].
    /// The video size is the monitor size scaled by `max_resolution` (see
    /// `fit_resolution`).
    pub(crate) fn new(
        monitor: &Monitor,
        show_cursor: bool,
        max_resolution: Option<u32>,
        fps: u32,
        shared: Arc<CaptureShared>,
    ) -> windows::core::Result<Self> {
        // GPU-less machines (VMs, CI) only have WARP.
        let (device, context) = create_device(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create_device(D3D_DRIVER_TYPE_WARP))?;
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: `dxgi` is a valid DXGI device.
        let direct3d: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: `monitor.handle` comes from EnumDisplayMonitors.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor.handle)? };
        let size = item.Size()?;
        let (width, height) = fit_resolution(
            size.Width.max(2) as u32,
            size.Height.max(2) as u32,
            max_resolution,
        );

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &direct3d,
            PIXEL_FORMAT,
            POOL_BUFFERS,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        if session_has_property("IsCursorCaptureEnabled") {
            session.SetIsCursorCaptureEnabled(show_cursor)?;
        }
        if session_has_property("IsBorderRequired") {
            // Unpackaged apps may not be allowed to drop the border on some
            // builds; the recording works either way.
            let _ = session.SetIsBorderRequired(false);
        }

        let copier = Mutex::new(Copier {
            device,
            context,
            direct3d,
            staging: None,
            pool_size: size,
            out_w: width,
            out_h: height,
            // 3/4 of a frame period: jitter around exactly 1/fps (fps equal
            // to the refresh rate) must not drop every other frame.
            min_interval: 10_000_000 * 3 / 4 / i64::from(fps.max(1)),
            last_processed: None,
        });
        let frame_shared = shared.clone();
        let arrived_token = pool.FrameArrived(&TypedEventHandler::<
            Direct3D11CaptureFramePool,
            IInspectable,
        >::new(move |sender, _| {
            let Some(pool) = sender.as_ref() else {
                return Ok(());
            };
            let Ok(frame) = pool.TryGetNextFrame() else {
                return Ok(());
            };
            let Ok(mut copier) = copier.lock() else {
                return Ok(());
            };
            if let Err(e) = on_frame(&mut copier, pool, &frame, &frame_shared) {
                if let Ok(mut slot) = frame_shared.error.lock() {
                    *slot = Some(e.to_string());
                }
            }
            let _ = frame.Close();
            Ok(())
        }))?;
        let closed_shared = shared;
        let closed_token = item.Closed(
            &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                closed_shared.closed.store(true, Ordering::SeqCst);
                Ok(())
            }),
        )?;
        Ok(Capture {
            item,
            pool,
            session,
            arrived_token,
            closed_token,
            width,
            height,
        })
    }
}

impl Capture {
    /// Starts the frame flow. Called last in setup, so the first frame
    /// (time 0 of the video) is not older than `start_recording`'s return.
    pub(crate) fn begin(&self) -> windows::core::Result<()> {
        self.session.StartCapture()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.arrived_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Copies `frame` to the CPU, scales it and publishes it as the latest frame.
fn on_frame(
    copier: &mut Copier,
    pool: &Direct3D11CaptureFramePool,
    frame: &Direct3D11CaptureFrame,
    shared: &CaptureShared,
) -> windows::core::Result<()> {
    let time = frame.SystemRelativeTime()?.Duration;
    if let Some(last) = copier.last_processed {
        if time - last < copier.min_interval {
            return Ok(());
        }
    }
    let content = frame.ContentSize()?;
    if content.Width != copier.pool_size.Width || content.Height != copier.pool_size.Height {
        // The monitor changed resolution: resize the pool; later frames have
        // the new size. The output size stays fixed (the image is scaled).
        pool.Recreate(&copier.direct3d, PIXEL_FORMAT, POOL_BUFFERS, content)?;
        copier.pool_size = content;
    }
    let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
    // SAFETY: the frame surface is an ID3D11Texture2D.
    let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` is writable.
    unsafe { texture.GetDesc(&mut desc) };

    let staging = match &copier.staging {
        Some((t, w, h)) if *w == desc.Width && *h == desc.Height => t.clone(),
        _ => {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut created = None;
            // SAFETY: valid description and out slot.
            unsafe {
                copier
                    .device
                    .CreateTexture2D(&staging_desc, None, Some(&mut created))?
            };
            let created = created
                .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            copier.staging = Some((created.clone(), desc.Width, desc.Height));
            created
        }
    };

    let src_w = (content.Width.max(1) as u32).min(desc.Width);
    let src_h = (content.Height.max(1) as u32).min(desc.Height);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: same-size textures of the same format; the context is only
    // used under the copier lock; Map/Unmap are paired.
    let scaled = unsafe {
        copier.context.CopyResource(&staging, &texture);
        copier
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let bytes =
            std::slice::from_raw_parts(mapped.pData as *const u8, pitch * desc.Height as usize);
        let scaled = scale_bgra(bytes, src_w, src_h, pitch, copier.out_w, copier.out_h);
        copier.context.Unmap(&staging, 0);
        scaled
    };

    copier.last_processed = Some(time);
    if let Ok(mut first) = shared.first_frame_time.lock() {
        if first.is_none() {
            // TimeSpan: 100 ns units of QueryPerformanceCounter time.
            *first = Some(time as f64 / 1e7);
        }
    }
    let scaled = Arc::new(scaled);
    if let Ok(mut latest) = shared.latest.lock() {
        *latest = Some(scaled);
    }
    Ok(())
}

//! What this machine can do: OS build, Graphics Capture, Media Foundation,
//! audio endpoints, monitors. Also the COM / Media Foundation lifetimes.

use crate::api::recorder::{AudioMode, DisplayInfo};
use windows::core::BOOL;
use windows::core::{w, HSTRING};
use windows::Foundation::Metadata::ApiInformation;
use windows::Graphics::Capture::GraphicsCaptureSession;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{FreeLibrary, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::Media::MediaFoundation::{MFShutdown, MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

/// Windows 10 2004: the first build with `WDA_EXCLUDEFROMCAPTURE` and
/// borderless / cursorless Graphics Capture we rely on.
const MIN_BUILD: u32 = 19041;

pub(crate) fn is_supported() -> bool {
    if windows_build() < MIN_BUILD {
        return false;
    }
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        return false;
    }
    if !media_foundation_present() {
        return false;
    }
    match MediaFoundation::start() {
        Ok(_mf) => true,
        Err(_) => false,
    }
}

/// The OS build number (19041 for Windows 10 2004). `RtlGetVersion` is not
/// subject to the manifest-based version lie of `GetVersionEx`.
pub(crate) fn windows_build() -> u32 {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid OSVERSIONINFOW with its size set.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status.is_ok() {
        info.dwBuildNumber
    } else {
        0
    }
}

/// Windows N editions without the Media Feature Pack have no Media
/// Foundation DLLs. They are delay-loaded (build.rs), so probe before the
/// first call into them.
fn media_foundation_present() -> bool {
    [w!("mfplat.dll"), w!("mfreadwrite.dll")]
        .into_iter()
        .all(|dll| {
            // SAFETY: loading a system DLL by name; freed right away.
            match unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) } {
                Ok(module) => {
                    // SAFETY: `module` was just loaded.
                    let _ = unsafe { FreeLibrary(module) };
                    true
                }
                Err(_) => false,
            }
        })
}

/// `MFStartup` / `MFShutdown` (both are reference counted by Windows).
pub(crate) struct MediaFoundation(());

impl MediaFoundation {
    pub(crate) fn start() -> windows::core::Result<Self> {
        if !media_foundation_present() {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_NOTIMPL,
                "Media Foundation is not installed",
            ));
        }
        // SAFETY: plain init call; balanced by Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(MediaFoundation(()))
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: balanced with the successful MFStartup in `start`.
        let _ = unsafe { MFShutdown() };
    }
}

/// COM on the current thread (multithreaded apartment) for the guard's
/// lifetime. If the thread already has another apartment, COM is usable
/// and nothing is undone on drop.
pub(crate) struct Com {
    initialized: bool,
}

impl Com {
    pub(crate) fn init() -> Self {
        // SAFETY: plain init call; balanced by Drop when it succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Com {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balanced with the successful CoInitializeEx.
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn device_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: standard COM activation; COM is initialized by the caller.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn has_default_endpoint(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> bool {
    // SAFETY: valid enumerator; the call only reads its arguments.
    unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }.is_ok()
}

/// `System` needs a playback device (loopback), `Mic` a capture device.
pub(crate) fn supported_audio() -> Vec<AudioMode> {
    let _com = Com::init();
    let mut modes = vec![AudioMode::None];
    let Ok(enumerator) = device_enumerator() else {
        return modes;
    };
    let system = has_default_endpoint(&enumerator, eRender);
    let mic = has_default_endpoint(&enumerator, eCapture);
    if system {
        modes.push(AudioMode::System);
    }
    if mic {
        modes.push(AudioMode::Mic);
    }
    if system && mic {
        modes.push(AudioMode::Both);
    }
    modes
}

/// A monitor as listed by [`monitors`].
pub(crate) struct Monitor {
    pub handle: HMONITOR,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// Monitors in `EnumDisplayMonitors` order, with the primary moved first.
/// `DisplayInfo.id` is the index in this list.
pub(crate) fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<HMONITOR>` passed below, alive for
        // the duration of EnumDisplayMonitors.
        let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        list.push(handle);
        true.into()
    }

    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during this call and only touches
    // `handles`.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
        );
    }
    let mut list: Vec<Monitor> = handles
        .into_iter()
        .filter_map(|handle| {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: `info` is a valid MONITORINFO with its size set.
            if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
                return None;
            }
            let r = info.rcMonitor;
            Some(Monitor {
                handle,
                width: r.right - r.left,
                height: r.bottom - r.top,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            })
        })
        .collect();
    // Stable: the others keep their enumeration order.
    list.sort_by_key(|m| !m.primary);
    list
}

pub(crate) fn get_displays() -> Vec<DisplayInfo> {
    monitors()
        .iter()
        .enumerate()
        .map(|(i, m)| DisplayInfo {
            id: i as u32,
            title: format!(
                "Display {} ({}×{}){}",
                i + 1,
                m.width,
                m.height,
                if m.primary { ", primary" } else { "" }
            ),
        })
        .collect()
}

/// Whether `GraphicsCaptureSession` has `property` on this Windows build.
pub(crate) fn session_has_property(property: &str) -> bool {
    ApiInformation::IsPropertyPresent(
        &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
        &HSTRING::from(property),
    )
    .unwrap_or(false)
}

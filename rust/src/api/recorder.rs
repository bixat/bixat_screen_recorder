//! Desktop screen recorder (macOS / Windows / Linux).
//!
//! Pipeline:
//!   capture thread (scap)  --bounded channel, drops frames when full-->
//!   encoder thread (RGB -> I420 -> H.264 via OpenH264 -> MP4)
//!
//! Raw frames never cross the FFI boundary: Dart only starts/stops the
//! recording and receives the path of the finished `.mp4`.

/// Options for a desktop recording.
#[derive(Debug, Clone)]
pub struct RecordingConfig {
    /// Absolute path of the `.mp4` file to write.
    pub output_path: String,
    /// Target frames per second (frames are only produced when the screen changes).
    pub fps: u32,
    /// Display to capture; `None` captures the main display.
    pub display_id: Option<u32>,
    pub show_cursor: bool,
    /// Downscale so the shorter side of the video is at most this many pixels
    /// (1080 = "1080p"). `None` keeps the native size.
    pub max_resolution: Option<u32>,
    /// H.264 bitrate. `None` picks one from the resolution and fps.
    pub bitrate_kbps: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub path: String,
    pub duration_ms: u64,
    pub frame_count: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub id: u32,
    pub title: String,
}

/// Whether screen capture works on this OS (and OS version).
pub fn is_supported() -> bool {
    imp::is_supported()
}

pub fn has_permission() -> bool {
    imp::has_permission()
}

/// Shows the OS permission prompt if needed. On macOS the user usually has to
/// restart the app after granting Screen Recording access.
pub fn request_permission() -> bool {
    imp::request_permission()
}

pub fn get_displays() -> Vec<DisplayInfo> {
    imp::get_displays()
}

pub fn is_recording() -> bool {
    imp::is_recording()
}

pub fn start_recording(config: RecordingConfig) -> anyhow::Result<()> {
    imp::start_recording(config)
}

/// Stops the recording, finalizes the MP4 and returns its details.
pub fn stop_recording() -> anyhow::Result<RecordingResult> {
    imp::stop_recording()
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
use desktop as imp;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
use unsupported as imp;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod unsupported {
    use super::*;

    pub(super) fn is_supported() -> bool {
        false
    }
    pub(super) fn has_permission() -> bool {
        false
    }
    pub(super) fn request_permission() -> bool {
        false
    }
    pub(super) fn get_displays() -> Vec<DisplayInfo> {
        Vec::new()
    }
    pub(super) fn is_recording() -> bool {
        false
    }
    pub(super) fn start_recording(_config: RecordingConfig) -> anyhow::Result<()> {
        anyhow::bail!("Rust screen recording is not supported on this platform")
    }
    pub(super) fn stop_recording() -> anyhow::Result<RecordingResult> {
        anyhow::bail!("Rust screen recording is not supported on this platform")
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod desktop {
    use super::*;
    use anyhow::{anyhow, bail, Context};
    use scap::{
        capturer::{Capturer, Options, Resolution},
        frame::{Frame, FrameType},
        Target,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    struct Session {
        stop: Arc<AtomicBool>,
        encoder: JoinHandle<anyhow::Result<RecordingResult>>,
    }

    static SESSION: Mutex<Option<Session>> = Mutex::new(None);

    pub(super) fn is_supported() -> bool {
        scap::is_supported()
    }

    pub(super) fn has_permission() -> bool {
        scap::has_permission()
    }

    pub(super) fn request_permission() -> bool {
        scap::has_permission() || scap::request_permission()
    }

    pub(super) fn get_displays() -> Vec<DisplayInfo> {
        scap::get_all_targets()
            .into_iter()
            .filter_map(|t| match t {
                Target::Display(d) => Some(DisplayInfo {
                    id: d.id,
                    title: d.title,
                }),
                _ => None,
            })
            .collect()
    }

    pub(super) fn is_recording() -> bool {
        SESSION.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    pub(super) fn start_recording(config: RecordingConfig) -> anyhow::Result<()> {
        let mut session = SESSION.lock().map_err(|_| anyhow!("recorder state poisoned"))?;
        if session.is_some() {
            bail!("A recording is already in progress");
        }
        if !scap::is_supported() {
            bail!("Screen capture is not supported on this OS version");
        }
        if !scap::has_permission() {
            bail!("Screen recording permission not granted");
        }
        if config.fps == 0 || config.fps > 120 {
            bail!("fps must be between 1 and 120");
        }

        let target = match config.display_id {
            None => None,
            Some(id) => Some(
                scap::get_all_targets()
                    .into_iter()
                    .find(|t| matches!(t, Target::Display(d) if d.id == id))
                    .ok_or_else(|| anyhow!("Display {id} not found"))?,
            ),
        };

        let options = Options {
            fps: config.fps,
            target,
            show_cursor: config.show_cursor,
            show_highlight: false,
            output_type: FrameType::BGRAFrame,
            output_resolution: Resolution::Captured,
            ..Default::default()
        };

        let stop = Arc::new(AtomicBool::new(false));
        // Small buffer: if the encoder falls behind we drop frames instead of
        // growing memory without bound.
        let (frame_tx, frame_rx) = mpsc::sync_channel::<(Instant, Frame)>(3);
        let (ready_tx, ready_rx) = mpsc::channel::<anyhow::Result<()>>();

        thread::Builder::new()
            .name("bixat-capture".into())
            .spawn(move || capture_loop(options, frame_tx, ready_tx))?;

        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => bail!("Timed out starting screen capture"),
        }

        let stop_enc = stop.clone();
        let encoder = thread::Builder::new()
            .name("bixat-encoder".into())
            .spawn(move || encode_loop(config, frame_rx, stop_enc))?;

        *session = Some(Session { stop, encoder });
        Ok(())
    }

    pub(super) fn stop_recording() -> anyhow::Result<RecordingResult> {
        let session = SESSION
            .lock()
            .map_err(|_| anyhow!("recorder state poisoned"))?
            .take()
            .ok_or_else(|| anyhow!("No recording in progress"))?;
        session.stop.store(true, Ordering::SeqCst);
        session
            .encoder
            .join()
            .map_err(|_| anyhow!("Encoder thread panicked"))?
    }

    fn capture_loop(
        options: Options,
        frame_tx: mpsc::SyncSender<(Instant, Frame)>,
        ready_tx: mpsc::Sender<anyhow::Result<()>>,
    ) {
        let mut capturer = match Capturer::build(options) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(anyhow!("Failed to create capturer: {e}")));
                return;
            }
        };
        capturer.start_capture();
        let _ = ready_tx.send(Ok(()));

        // `get_next_frame` blocks until the OS delivers a frame. When the
        // encoder stops it drops the receiver, so the next send fails and we exit.
        while let Ok(frame) = capturer.get_next_frame() {
            match frame_tx.try_send((Instant::now(), frame)) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
        capturer.stop_capture();
    }

    fn encode_loop(
        config: RecordingConfig,
        frame_rx: mpsc::Receiver<(Instant, Frame)>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<RecordingResult> {
        let mut writer = Mp4H264Writer::new(&config);
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            match frame_rx.recv_timeout(Duration::from_millis(50)) {
                Ok((at, frame)) => writer.push(at, &frame)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(frame_rx);
        writer.finish(Instant::now())
    }

    // ---------------------------------------------------------------------
    // Pixel conversion
    // ---------------------------------------------------------------------

    /// Byte layout of a packed RGB frame.
    #[derive(Clone, Copy)]
    struct Layout {
        bpp: usize,
        r: usize,
        g: usize,
        b: usize,
    }

    const BGRA: Layout = Layout { bpp: 4, r: 2, g: 1, b: 0 };
    const RGBX: Layout = Layout { bpp: 4, r: 0, g: 1, b: 2 };
    const XBGR: Layout = Layout { bpp: 4, r: 3, g: 2, b: 1 };
    const RGB: Layout = Layout { bpp: 3, r: 0, g: 1, b: 2 };

    struct SrcImage<'a> {
        data: &'a [u8],
        width: usize,
        height: usize,
        stride: usize,
        layout: Layout,
    }

    fn src_image(frame: &Frame) -> Option<SrcImage<'_>> {
        let (data, w, h, layout) = match frame {
            Frame::BGRA(f) => (&f.data, f.width, f.height, BGRA),
            Frame::BGRx(f) => (&f.data, f.width, f.height, BGRA),
            Frame::BGR0(f) => (&f.data, f.width, f.height, BGRA),
            Frame::RGBx(f) => (&f.data, f.width, f.height, RGBX),
            Frame::XBGR(f) => (&f.data, f.width, f.height, XBGR),
            Frame::RGB(f) => (&f.data, f.width, f.height, RGB),
            Frame::YUVFrame(_) => return None, // not requested
        };
        if w <= 1 || h <= 1 || data.is_empty() {
            return None; // macOS sends empty "idle" frames when nothing changed
        }
        let (w, h) = (w as usize, h as usize);
        let min_stride = w * layout.bpp;
        let stride = if data.len() % h == 0 && data.len() / h >= min_stride {
            data.len() / h
        } else {
            min_stride
        };
        if data.len() < stride * (h - 1) + min_stride {
            return None;
        }
        Some(SrcImage { data, width: w, height: h, stride, layout })
    }

    /// Converts (and nearest-neighbour scales) a packed RGB image into an I420
    /// buffer of `dw x dh` (both even). BT.601 limited range.
    fn rgb_to_i420(src: &SrcImage, dst: &mut [u8], dw: usize, dh: usize) {
        let (y_plane, uv) = dst.split_at_mut(dw * dh);
        let (u_plane, v_plane) = uv.split_at_mut(dw * dh / 4);
        let l = src.layout;
        let xmap: Vec<usize> = (0..dw).map(|x| (x * src.width / dw) * l.bpp).collect();

        let px = |sy: usize, sx_off: usize| -> (i32, i32, i32) {
            let i = sy * src.stride + sx_off;
            let p = &src.data[i..i + l.bpp];
            (p[l.r] as i32, p[l.g] as i32, p[l.b] as i32)
        };

        for y in (0..dh).step_by(2) {
            let sy0 = y * src.height / dh;
            let sy1 = (y + 1) * src.height / dh;
            for x in (0..dw).step_by(2) {
                let mut rs = 0;
                let mut gs = 0;
                let mut bs = 0;
                for (dy, sy) in [(0, sy0), (1, sy1)] {
                    for dx in 0..2 {
                        let (r, g, b) = px(sy, xmap[x + dx]);
                        y_plane[(y + dy) * dw + x + dx] =
                            (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                        rs += r;
                        gs += g;
                        bs += b;
                    }
                }
                let (r, g, b) = (rs >> 2, gs >> 2, bs >> 2);
                let ci = (y / 2) * (dw / 2) + x / 2;
                u_plane[ci] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                v_plane[ci] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
            }
        }
    }

    // ---------------------------------------------------------------------
    // H.264 + MP4
    // ---------------------------------------------------------------------

    use bytes::Bytes;
    use mp4::{AvcConfig, FourCC, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType};
    use openh264::encoder::{
        BitRate, Encoder, EncoderConfig, FrameRate, FrameType as H264FrameType, UsageType,
    };
    use openh264::formats::YUVSlices;
    use openh264::OpenH264API;
    use std::fs::File;
    use std::io::BufWriter;

    const TIMESCALE: u32 = 1000; // milliseconds

    struct PendingSample {
        time_ms: u64,
        data: Vec<u8>,
        is_sync: bool,
    }

    struct Mp4H264Writer {
        path: String,
        fps: u32,
        max_resolution: Option<u32>,
        bitrate_kbps: Option<u32>,
        width: usize,
        height: usize,
        yuv: Vec<u8>,
        encoder: Option<Encoder>,
        mp4: Option<Mp4Writer<BufWriter<File>>>,
        start: Option<Instant>,
        pending: Option<PendingSample>,
        frames: u64,
        last_time_ms: u64,
    }

    impl Mp4H264Writer {
        fn new(config: &RecordingConfig) -> Self {
            Self {
                path: config.output_path.clone(),
                fps: config.fps,
                max_resolution: config.max_resolution,
                bitrate_kbps: config.bitrate_kbps,
                width: 0,
                height: 0,
                yuv: Vec::new(),
                encoder: None,
                mp4: None,
                start: None,
                pending: None,
                frames: 0,
                last_time_ms: 0,
            }
        }

        fn init(&mut self, src_w: usize, src_h: usize) -> anyhow::Result<()> {
            let (mut w, mut h) = (src_w, src_h);
            if let Some(max) = self.max_resolution.map(|m| m as usize) {
                let short = w.min(h);
                if short > max && max >= 2 {
                    w = w * max / short;
                    h = h * max / short;
                }
            }
            self.width = w & !1;
            self.height = h & !1;
            self.yuv = vec![0; self.width * self.height * 3 / 2];

            let bps = match self.bitrate_kbps {
                Some(k) => k * 1000,
                // ~0.1 bits per pixel per frame, clamped to something sane.
                None => ((self.width * self.height) as f64 * self.fps as f64 * 0.1)
                    .clamp(1_000_000.0, 40_000_000.0) as u32,
            };
            let cfg = EncoderConfig::new()
                .bitrate(BitRate::from_bps(bps))
                .max_frame_rate(FrameRate::from_hz(self.fps as f32))
                .usage_type(UsageType::ScreenContentRealTime)
                .skip_frames(false);
            self.encoder = Some(
                Encoder::with_api_config(OpenH264API::from_source(), cfg)
                    .context("Failed to create H.264 encoder")?,
            );
            Ok(())
        }

        fn push(&mut self, at: Instant, frame: &Frame) -> anyhow::Result<()> {
            let Some(src) = src_image(frame) else { return Ok(()) };
            if self.encoder.is_none() {
                self.init(src.width, src.height)?;
            }
            let start = *self.start.get_or_insert(at);
            let time_ms = at.duration_since(start).as_millis() as u64;
            // Keep timestamps strictly increasing.
            if self.frames > 0 && time_ms <= self.last_time_ms {
                return Ok(());
            }

            // If the source size changes mid-recording (e.g. resolution change),
            // it is scaled into the original canvas.
            rgb_to_i420(&src, &mut self.yuv, self.width, self.height);

            let (w, h) = (self.width, self.height);
            let (y, uv) = self.yuv.split_at(w * h);
            let (u, v) = uv.split_at(w * h / 4);
            let slices = YUVSlices::new((y, u, v), (w, h), (w, w / 2, w / 2));

            let encoder = self.encoder.as_mut().unwrap();
            let bitstream = encoder.encode(&slices).context("H.264 encode failed")?;
            let is_sync = matches!(bitstream.frame_type(), H264FrameType::IDR | H264FrameType::I);

            let mut sps = None;
            let mut pps = None;
            let mut sample = Vec::new();
            for li in 0..bitstream.num_layers() {
                let Some(layer) = bitstream.layer(li) else { continue };
                for ni in 0..layer.nal_count() {
                    let Some(nal) = layer.nal_unit(ni).map(strip_start_code) else { continue };
                    if nal.is_empty() {
                        continue;
                    }
                    match nal[0] & 0x1f {
                        7 => sps = Some(nal.to_vec()),
                        8 => pps = Some(nal.to_vec()),
                        _ => {
                            sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                            sample.extend_from_slice(nal);
                        }
                    }
                }
            }

            if self.mp4.is_none() {
                match (sps, pps) {
                    (Some(sps), Some(pps)) => self.open_mp4(sps, pps)?,
                    // Can't start a file before the first keyframe.
                    _ => return Ok(()),
                }
            }
            if sample.is_empty() {
                return Ok(()); // skipped frame: previous sample just lasts longer
            }

            self.flush_pending(time_ms)?;
            self.pending = Some(PendingSample { time_ms, data: sample, is_sync });
            self.last_time_ms = time_ms;
            self.frames += 1;
            Ok(())
        }

        fn open_mp4(&mut self, sps: Vec<u8>, pps: Vec<u8>) -> anyhow::Result<()> {
            if let Some(dir) = std::path::Path::new(&self.path).parent() {
                if !dir.as_os_str().is_empty() {
                    std::fs::create_dir_all(dir).ok();
                }
            }
            let file = File::create(&self.path)
                .with_context(|| format!("Cannot create output file {}", self.path))?;
            let cfg = Mp4Config {
                major_brand: FourCC::from(*b"isom"),
                minor_version: 512,
                compatible_brands: vec![
                    FourCC::from(*b"isom"),
                    FourCC::from(*b"iso2"),
                    FourCC::from(*b"avc1"),
                    FourCC::from(*b"mp41"),
                ],
                timescale: TIMESCALE,
            };
            let mut mp4 = Mp4Writer::write_start(BufWriter::new(file), &cfg)?;
            mp4.add_track(&TrackConfig {
                track_type: TrackType::Video,
                timescale: TIMESCALE,
                language: "und".into(),
                media_conf: MediaConfig::AvcConfig(AvcConfig {
                    width: self.width as u16,
                    height: self.height as u16,
                    seq_param_set: sps,
                    pic_param_set: pps,
                }),
            })?;
            self.mp4 = Some(mp4);
            Ok(())
        }

        /// Writes the buffered sample now that its duration is known.
        fn flush_pending(&mut self, next_time_ms: u64) -> anyhow::Result<()> {
            if let (Some(p), Some(mp4)) = (self.pending.take(), self.mp4.as_mut()) {
                let duration = next_time_ms.saturating_sub(p.time_ms).max(1) as u32;
                mp4.write_sample(
                    1,
                    &Mp4Sample {
                        start_time: p.time_ms,
                        duration,
                        rendering_offset: 0,
                        is_sync: p.is_sync,
                        bytes: Bytes::from(p.data),
                    },
                )?;
            }
            Ok(())
        }

        fn finish(mut self, now: Instant) -> anyhow::Result<RecordingResult> {
            let Some(start) = self.start else {
                bail!("No frames were captured")
            };
            if self.mp4.is_none() {
                bail!("No frames were encoded");
            }
            let end_ms = (now.duration_since(start).as_millis() as u64).max(self.last_time_ms + 1);
            self.flush_pending(end_ms)?;
            let mut mp4 = self.mp4.take().unwrap();
            mp4.write_end()?;
            use std::io::Write;
            mp4.into_writer().flush()?;
            Ok(RecordingResult {
                path: self.path,
                duration_ms: end_ms,
                frame_count: self.frames,
                width: self.width as u32,
                height: self.height as u32,
            })
        }
    }

    fn strip_start_code(nal: &[u8]) -> &[u8] {
        if nal.starts_with(&[0, 0, 0, 1]) {
            &nal[4..]
        } else if nal.starts_with(&[0, 0, 1]) {
            &nal[3..]
        } else {
            nal
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use scap::frame::BGRAFrame;

        /// Records the real screen for ~3s. Needs screen-recording permission
        /// for the terminal: `cargo test --release -- --ignored --nocapture`.
        #[test]
        #[ignore]
        fn records_real_screen() {
            if !has_permission() {
                eprintln!("SKIP: no screen recording permission");
                return;
            }
            let path = std::env::temp_dir().join("bixat_live.mp4");
            start_recording(RecordingConfig {
                output_path: path.to_string_lossy().into(),
                fps: 30,
                display_id: None,
                show_cursor: true,
                max_resolution: Some(1080),
                bitrate_kbps: None,
            })
            .unwrap();
            std::thread::sleep(Duration::from_secs(3));
            let r = stop_recording().unwrap();
            println!("RESULT {r:?}");
            assert!(r.frame_count > 0);
            assert!(!is_recording());
        }

        #[test]
        fn encodes_synthetic_frames_to_mp4() {
            let dir = std::env::temp_dir().join("bixat_rec_test");
            let path = dir.join("out.mp4");
            let cfg = RecordingConfig {
                output_path: path.to_string_lossy().into(),
                fps: 30,
                display_id: None,
                show_cursor: false,
                max_resolution: Some(240),
                bitrate_kbps: None,
            };
            let mut w = Mp4H264Writer::new(&cfg);
            let t0 = Instant::now();
            let (fw, fh) = (641usize, 481usize); // odd sizes on purpose
            for i in 0..30u64 {
                let mut data = vec![0u8; fw * fh * 4];
                for (p, px) in data.chunks_exact_mut(4).enumerate() {
                    px[0] = (p % 256) as u8;
                    px[1] = (i * 8) as u8;
                    px[2] = ((p / fw) % 256) as u8;
                    px[3] = 255;
                }
                let f = Frame::BGRA(BGRAFrame { display_time: 0, width: fw as i32, height: fh as i32, data });
                w.push(t0 + Duration::from_millis(i * 33), &f).unwrap();
            }
            let res = w.finish(t0 + Duration::from_millis(1000)).unwrap();
            assert_eq!(res.frame_count, 30);
            assert_eq!(res.height, 240);
            assert_eq!(res.width % 2, 0);

            let file = File::open(&path).unwrap();
            let size = file.metadata().unwrap().len();
            let reader = mp4::Mp4Reader::read_header(std::io::BufReader::new(file), size).unwrap();
            let track = reader.tracks().get(&1).unwrap();
            assert_eq!(track.sample_count(), 30);
            assert_eq!(track.width() as u32, res.width);
        }
    }
}

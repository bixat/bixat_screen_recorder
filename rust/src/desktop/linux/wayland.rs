//! Wayland capture: the ScreenCast portal's PipeWire stream fed into the
//! recording pipeline through `appsrc`, its cursor metadata into the
//! cursor track.
//!
//! Frames are timestamped with the PipeWire buffer's time (CLOCK_MONOTONIC,
//! like the pipeline clock), so `first_frame_host_time` and the track's
//! `t` share the clock of `host_time_now`.

use super::cursor_log::{self, CursorLog};
use super::pipeline::{self, EncodeSpec, Recorder};
use super::portal::{self, PortalSession};
use super::pw_stream::{self, CursorMeta, Frame, PwStream, StreamHandler, StreamState};
use super::spa_pod::VideoInfo;
use crate::api::recorder::RecordingConfig;
use crate::desktop::common::bitrate::{default_kbps, fit_resolution};
use crate::desktop::common::{err, ErrorCode};
use crate::desktop::cursor_track::CursorTrackWriter;
use ashpd::desktop::screencast::CursorMode;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// How long the stream may take to agree on a format after the dialog.
const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);
/// A PipeWire time further than this from now is not on our clock.
const MAX_CLOCK_SKEW_NS: i64 = 1_000_000_000;
/// How long the stream may stay paused before the capture counts as ended.
const PAUSE_GRACE: Duration = Duration::from_secs(2);
/// Frames waiting in `appsrc` before new ones are dropped.
const MAX_QUEUED_FRAMES: u64 = 4;

/// Whether GStreamer and libpipewire are there (no D-Bus round trip).
pub(crate) fn ready() -> bool {
    pipeline::init().is_ok() && pw_stream::available()
}

/// [`ready`] and the ScreenCast portal can share a monitor.
pub(crate) fn supported() -> bool {
    ready() && portal::available()
}

/// State shared by the PipeWire thread, the portal and the recorder.
struct Shared {
    fps: u32,
    format: Mutex<Option<VideoInfo>>,
    format_changed: Condvar,
    appsrc: OnceLock<(gst_app::AppSrc, VideoInfo)>,
    recorder: OnceLock<Arc<Recorder>>,
    cursor: Mutex<Option<CursorLog>>,
    streaming: AtomicBool,
    /// Bumped on every Paused and Streaming state (see `state_changed`).
    pauses: AtomicU64,
    ended_by_system: AtomicBool,
    /// The capture is being closed: the stream's own disconnect is not
    /// the system ending it.
    closing: AtomicBool,
}

impl Shared {
    /// The system ended the capture: finish the recording.
    fn end_by_system(&self, why: &str) {
        if self.closing.load(Ordering::SeqCst) || self.ended_by_system.swap(true, Ordering::SeqCst)
        {
            return;
        }
        eprintln!("bixat_screen_recorder: screen cast ended: {why}");
        if let Some(recorder) = self.recorder.get() {
            recorder.request_stop();
        }
        // Wake `wait_for_format` (taking the lock so the wake-up can't
        // fall between its check and its wait).
        drop(self.format.lock());
        self.format_changed.notify_all();
    }

    fn wait_for_format(&self) -> anyhow::Result<VideoInfo> {
        let slot = self
            .format
            .lock()
            .map_err(|_| err(ErrorCode::Failed, "stream state is poisoned"))?;
        let (slot, _) = self
            .format_changed
            .wait_timeout_while(slot, FORMAT_TIMEOUT, |f| {
                f.is_none() && !self.ended_by_system.load(Ordering::SeqCst)
            })
            .map_err(|_| err(ErrorCode::Failed, "stream state is poisoned"))?;
        slot.ok_or_else(|| err(ErrorCode::Failed, "the screen cast sent no video format"))
    }
}

/// `CLOCK_MONOTONIC` now, in ns.
fn now_ns() -> i64 {
    (super::host_time_now() * 1e9) as i64
}

/// The buffer's host time in ns: its PipeWire time when that is on our
/// clock, else now.
fn host_ns(pts_ns: Option<i64>) -> i64 {
    let now = now_ns();
    match pts_ns {
        Some(pts) if (pts - now).abs() <= MAX_CLOCK_SKEW_NS => pts,
        _ => now,
    }
}

/// Runs on PipeWire's thread.
struct Handler {
    shared: Arc<Shared>,
    last_pts: Option<gst::ClockTime>,
    warned_size: bool,
}

impl Handler {
    fn push_frame(&mut self, frame: &Frame<'_>, host_ns: i64) {
        let Some((appsrc, info)) = self.shared.appsrc.get() else {
            return;
        };
        if frame.info.width != info.width || frame.info.height != info.height {
            if !self.warned_size {
                self.warned_size = true;
                eprintln!(
                    "bixat_screen_recorder: the shared screen changed size to {}x{}; \
                     dropping frames",
                    frame.info.width, frame.info.height
                );
            }
            return;
        }
        if appsrc.current_state() != gst::State::Playing {
            return;
        }
        let Some(base) = appsrc.base_time() else {
            return;
        };
        let Some(pts) = u64::try_from(host_ns)
            .ok()
            .and_then(|ns| ns.checked_sub(base.nseconds()))
            .map(gst::ClockTime::from_nseconds)
        else {
            return;
        };
        // At most `fps` frames per second (a little slack for jitter).
        let interval = gst::ClockTime::from_nseconds(900_000_000 / u64::from(self.shared.fps));
        if self.last_pts.is_some_and(|last| pts < last + interval) {
            return;
        }
        let row = info.width as usize * 4;
        let size = row * info.height as usize;
        if appsrc.current_level_bytes() > MAX_QUEUED_FRAMES * size as u64 {
            return;
        }
        let mut data = Vec::with_capacity(size);
        for y in 0..info.height as usize {
            data.extend_from_slice(&frame.data[y * frame.stride..][..row]);
        }
        let mut buffer = gst::Buffer::from_mut_slice(data);
        if let Some(b) = buffer.get_mut() {
            b.set_pts(pts);
        }
        if appsrc.push_buffer(buffer).is_ok() {
            self.last_pts = Some(pts);
        }
    }

    fn log_cursor(&self, cursor: Option<&CursorMeta<'_>>, host_ns: i64) {
        let Ok(mut slot) = self.shared.cursor.lock() else {
            return;
        };
        let Some(log) = slot.as_mut() else {
            return;
        };
        if !log.has_first_frame() {
            if let Some(first) = self
                .shared
                .recorder
                .get()
                .and_then(|r| r.first_frame_host_time())
            {
                log.set_first_frame(first);
            }
        }
        let Some(meta) = cursor else {
            return;
        };
        let Some(size) = self
            .shared
            .format
            .lock()
            .ok()
            .and_then(|f| f.map(|i| (i.width, i.height)))
        else {
            return;
        };
        log.cursor(host_ns as f64 / 1e9, meta, size);
    }
}

impl StreamHandler for Handler {
    fn format_changed(&mut self, info: VideoInfo) {
        if let Ok(mut slot) = self.shared.format.lock() {
            *slot = Some(info);
        }
        self.shared.format_changed.notify_all();
    }

    fn buffer(
        &mut self,
        pts_ns: Option<i64>,
        frame: Option<Frame<'_>>,
        cursor: Option<CursorMeta<'_>>,
    ) {
        let host = host_ns(pts_ns);
        if let Some(frame) = &frame {
            self.push_frame(frame, host);
        }
        self.log_cursor(cursor.as_ref(), host);
    }

    fn state_changed(&mut self, state: StreamState, error: Option<String>) {
        match state {
            StreamState::Streaming => self.shared.streaming.store(true, Ordering::SeqCst),
            StreamState::Error => self
                .shared
                .end_by_system(&error.unwrap_or_else(|| "stream error".into())),
            StreamState::Unconnected if self.shared.streaming.load(Ordering::SeqCst) => {
                self.shared.end_by_system("stream disconnected")
            }
            // Streaming → Paused: the link is gone (the shared screen went
            // away) or the stream is renegotiating. Only the first lasts.
            StreamState::Paused if self.shared.streaming.load(Ordering::SeqCst) => {
                let paused = self.shared.pauses.fetch_add(1, Ordering::SeqCst) + 1;
                let shared = self.shared.clone();
                let _ = std::thread::Builder::new()
                    .name("bixat-pw-paused".into())
                    .spawn(move || {
                        std::thread::sleep(PAUSE_GRACE);
                        if shared.pauses.load(Ordering::SeqCst) == paused {
                            shared.end_by_system("the shared screen went away");
                        }
                    });
            }
            _ => {}
        }
        if state == StreamState::Streaming {
            // Cancels a pending pause.
            self.shared.pauses.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The cursor track for a session in `mode`: a [`CursorLog`] when the
/// cursor comes as metadata, else nothing to log (the file stays empty).
/// The bool is `cursor_embedded`.
fn cursor_track(path: Option<&str>, mode: CursorMode) -> anyhow::Result<(Option<CursorLog>, bool)> {
    let embedded = mode == CursorMode::EMBEDDED;
    let Some(path) = path else {
        return Ok((None, embedded));
    };
    let writer = CursorTrackWriter::create(path).map_err(|e| err(ErrorCode::Failed, e))?;
    if mode == CursorMode::METADATA {
        Ok((
            Some(CursorLog::new(writer, cursor_log::load_theme())),
            embedded,
        ))
    } else {
        Ok((None, embedded))
    }
}

/// A running Wayland capture, owned by the recording thread.
pub(crate) struct Capture {
    // Field order is drop order: stop PipeWire before closing the session.
    stream: Option<PwStream>,
    portal: Option<PortalSession>,
    shared: Arc<Shared>,
    pub cursor_embedded: bool,
}

impl Capture {
    /// Whether the system ended the capture (as opposed to `stop`).
    pub(crate) fn ended_by_system(&self) -> bool {
        self.shared.ended_by_system.load(Ordering::SeqCst)
    }

    /// Stops the stream, closes the session and flushes the cursor track.
    pub(crate) fn close(mut self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        self.stream = None;
        self.portal = None;
        if let Ok(mut slot) = self.shared.cursor.lock() {
            if let Some(log) = slot.as_mut() {
                log.flush();
            }
            *slot = None;
        }
    }
}

/// Opens the portal (the user picks a monitor), connects the stream and
/// starts recording. `display_id` and `exclude_this_app` don't apply: the
/// dialog decides what is shared.
pub(crate) fn start(config: &RecordingConfig) -> anyhow::Result<(Arc<Recorder>, Capture)> {
    if !pw_stream::available() {
        return Err(err(
            ErrorCode::Unsupported,
            "Wayland capture needs libpipewire-0.3 (install pipewire)",
        ));
    }
    let encoder = pipeline::check_elements(&["appsrc"], config.audio)?;
    let mut portal = portal::open(config.show_cursor, config.cursor_track_path.is_some())?;
    let source = Source {
        fd: portal
            .take_fd()
            .ok_or_else(|| err(ErrorCode::Failed, "the portal gave no PipeWire remote"))?,
        node_id: portal.node_id,
        size: portal.size,
        cursor_mode: portal.cursor_mode,
    };
    record(config, encoder, source, Some(portal))
}

/// A PipeWire video node to record.
struct Source {
    /// The PipeWire remote it is on.
    fd: OwnedFd,
    node_id: u32,
    /// Its expected size, if known.
    size: Option<(u32, u32)>,
    cursor_mode: CursorMode,
}

/// Connects to `source` and records it like [`start`]. `portal` (kept
/// open until the capture closes) reports when the system ends the share.
fn record(
    config: &RecordingConfig,
    encoder: &'static str,
    source: Source,
    portal: Option<PortalSession>,
) -> anyhow::Result<(Arc<Recorder>, Capture)> {
    let (cursor, cursor_embedded) =
        cursor_track(config.cursor_track_path.as_deref(), source.cursor_mode)?;
    let shared = Arc::new(Shared {
        fps: config.fps,
        format: Mutex::new(None),
        format_changed: Condvar::new(),
        appsrc: OnceLock::new(),
        recorder: OnceLock::new(),
        cursor: Mutex::new(cursor),
        streaming: AtomicBool::new(false),
        pauses: AtomicU64::new(0),
        ended_by_system: AtomicBool::new(false),
        closing: AtomicBool::new(false),
    });
    if let Some(portal) = &portal {
        let shared = shared.clone();
        portal.on_closed(move || shared.end_by_system("the portal closed the session"));
    }
    let stream = PwStream::connect(
        source.fd,
        source.node_id,
        source.size.unwrap_or((1920, 1080)),
        source.cursor_mode == CursorMode::METADATA,
        Box::new(Handler {
            shared: shared.clone(),
            last_pts: None,
            warned_size: false,
        }),
    )
    .map_err(|e| err(ErrorCode::Failed, e))?;
    let capture = Capture {
        stream: Some(stream),
        portal,
        shared: shared.clone(),
        cursor_embedded,
    };
    let info = shared.wait_for_format()?;
    if capture.ended_by_system() {
        return Err(err(
            ErrorCode::Cancelled,
            "the screen cast ended before recording",
        ));
    }

    let (width, height) = fit_resolution(info.width, info.height, config.max_resolution);
    let appsrc = gst_app::AppSrc::builder()
        .caps(
            &gst::Caps::builder("video/x-raw")
                .field("format", info.format.gst_name())
                .field("width", info.width as i32)
                .field("height", info.height as i32)
                .field("framerate", gst::Fraction::new(config.fps as i32, 1))
                .build(),
        )
        .format(gst::Format::Time)
        .is_live(true)
        .do_timestamp(false)
        .build();
    let _ = shared.appsrc.set((appsrc.clone(), info));
    let recorder = Arc::new(pipeline::build(
        appsrc.upcast(),
        &EncodeSpec {
            path: config.output_path.clone(),
            width,
            height,
            scale: (width, height) != (info.width, info.height),
            fps: config.fps,
            bitrate_kbps: config
                .bitrate_kbps
                .unwrap_or_else(|| default_kbps(width, height, config.fps)),
            encoder,
            audio: config.audio,
        },
    )?);
    let _ = shared.recorder.set(recorder.clone());
    // On error `capture` drops: the stream stops, the session closes.
    super::start_or_clean_up(&recorder, &config.output_path)?;
    Ok((recorder, capture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::recorder::AudioMode;
    use crate::desktop::linux::pw_stream::test_remote;
    use crate::desktop::linux::pw_stream::test_source::{TestSource, HEIGHT, WIDTH};

    fn temp_path(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("bixat_wayland_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("cursor.ndjson").to_string_lossy().into_owned()
    }

    #[test]
    fn embedded_fallback_leaves_an_empty_track() {
        let path = temp_path("embedded");
        std::fs::write(&path, "stale\n").unwrap();
        let (log, embedded) = cursor_track(Some(&path), CursorMode::EMBEDDED).unwrap();
        assert!(log.is_none());
        assert!(embedded);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn metadata_mode_logs_the_cursor() {
        let path = temp_path("metadata");
        let (log, embedded) = cursor_track(Some(&path), CursorMode::METADATA).unwrap();
        assert!(log.is_some());
        assert!(!embedded);
    }

    #[test]
    fn no_track_path_writes_nothing() {
        let (log, embedded) = cursor_track(None, CursorMode::HIDDEN).unwrap();
        assert!(log.is_none());
        assert!(!embedded);
        let (_, embedded) = cursor_track(None, CursorMode::EMBEDDED).unwrap();
        assert!(embedded);
    }

    fn test_config(dir: &std::path::Path) -> RecordingConfig {
        RecordingConfig {
            output_path: dir.join("out.mp4").to_string_lossy().into_owned(),
            fps: 30,
            display_id: None,
            show_cursor: false,
            max_resolution: None,
            bitrate_kbps: None,
            audio: AudioMode::None,
            exclude_this_app: false,
            cursor_track_path: Some(dir.join("cursor.ndjson").to_string_lossy().into_owned()),
        }
    }

    /// Records the test source (pw_test_source.rs) through `record`.
    fn record_test_source(
        name: &str,
    ) -> Option<(RecordingConfig, Arc<Recorder>, Capture, TestSource)> {
        let (Some(source_remote), Some(fd)) = (test_remote(), test_remote()) else {
            return None;
        };
        pipeline::init().unwrap();
        let source = TestSource::start(source_remote);
        let dir = std::path::PathBuf::from(temp_path(name));
        let config = test_config(dir.parent().unwrap());
        let encoder = pipeline::check_elements(&["appsrc"], AudioMode::None).unwrap();
        let (recorder, capture) = record(
            &config,
            encoder,
            Source {
                fd,
                node_id: source.node_id(),
                size: Some((WIDTH, HEIGHT)),
                cursor_mode: CursorMode::METADATA,
            },
            None,
        )
        .unwrap();
        Some((config, recorder, capture, source))
    }

    #[test]
    fn records_a_pipewire_stream_with_its_cursor_track() {
        let Some((config, recorder, capture, _source)) = record_test_source("record") else {
            return;
        };
        std::thread::sleep(Duration::from_millis(1500));
        recorder.request_stop();
        recorder.run().unwrap();
        assert!(!capture.ended_by_system());
        assert!(!capture.cursor_embedded);
        capture.close();
        pipeline::remux_to_mp4(&config.output_path).unwrap();

        assert_eq!((recorder.width, recorder.height), (WIDTH, HEIGHT));
        let duration = recorder.duration_ms();
        assert!((1000..=2500).contains(&duration), "{duration} ms");
        let first = recorder.first_frame_host_time().unwrap();
        let age = crate::desktop::linux::host_time_now() - first;
        assert!((1.0..5.0).contains(&age), "first frame {age} s ago");
        assert!(std::fs::metadata(&config.output_path).unwrap().len() > 1000);

        let track = std::fs::read_to_string(config.cursor_track_path.as_ref().unwrap()).unwrap();
        let lines: Vec<&str> = track.lines().collect();
        assert!(lines.len() >= 10, "{} samples:\n{track}", lines.len());
        let mut last_t = -1.0;
        for line in &lines {
            // {"t":…,"x":…,"y":0.5,"k":"arrow"}: y = 120 / 240.
            assert!(line.ends_with(r#","y":0.5,"k":"arrow"}"#), "{line}");
            let t: f64 = line[5..line.find(",").unwrap()].parse().unwrap();
            assert!(t >= 0.0 && t >= last_t && t < 2.5, "{line}");
            last_t = t;
            let x: f64 = line[line.find("\"x\":").unwrap() + 4..line.find(",\"y").unwrap()]
                .parse()
                .unwrap();
            assert!((10.0 / 320.0..110.0 / 320.0).contains(&x), "{line}");
        }
    }

    #[test]
    fn source_going_away_ends_the_recording() {
        let Some((config, recorder, capture, source)) = record_test_source("gone") else {
            return;
        };
        std::thread::sleep(Duration::from_millis(500));
        drop(source);
        // The stream disconnects; that asks the recorder to stop, so `run`
        // returns without `request_stop`.
        let ending = recorder.run().unwrap();
        assert!(matches!(ending, pipeline::Ending::Stopped));
        assert!(capture.ended_by_system());
        capture.close();
        pipeline::remux_to_mp4(&config.output_path).unwrap();
        assert!(recorder.duration_ms() >= 300);
    }

    #[test]
    fn pipewire_times_on_another_clock_fall_back_to_now() {
        let now = now_ns();
        assert_eq!(host_ns(Some(now - 5_000_000)), now - 5_000_000);
        let far = host_ns(Some(12_345));
        assert!((far - now).abs() < MAX_CLOCK_SKEW_NS, "{far} vs {now}");
        assert!((host_ns(None) - now).abs() < MAX_CLOCK_SKEW_NS);
    }
}

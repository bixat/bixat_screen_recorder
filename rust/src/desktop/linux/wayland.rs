//! Wayland capture: the ScreenCast portal's PipeWire stream fed into the
//! recording pipeline through `appsrc`, its cursor metadata into the
//! cursor track.
//!
//! Frames are timestamped with the PipeWire buffer's time (CLOCK_MONOTONIC,
//! like the pipeline clock), so `first_frame_host_time` and the track's
//! `t` share the clock of `host_time_now`.
//!
//! Compositors send a frame when the stream starts and then only when the
//! screen changes. The newest frame is kept, and a pusher thread feeds
//! `appsrc` at the recording's fps: each new frame once, and the last one
//! again while the screen stays still. So recording starts on an idle
//! screen (whose only frame came before the pipeline played), and the
//! video lasts until `stop`.

use super::cursor_log::{self, CursorLog};
use super::pipeline::{self, EncodeSpec, Recorder};
use super::portal::{self, PortalSession};
use super::pw_stream::{self, CursorMeta, Frame, PwStream, StreamHandler, StreamState};
use super::spa_pod::VideoInfo;
use crate::api::recorder::RecordingConfig;
use crate::desktop::common::bitrate::{default_kbps, fit_resolution};
use crate::desktop::common::pause::PauseClock;
use crate::desktop::common::{err, ErrorCode};
use crate::desktop::cursor_track::CursorTrackWriter;
use ashpd::desktop::screencast::CursorMode;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long the stream may take to agree on a format after the dialog.
const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);
/// A PipeWire time further than this from now is not on our clock.
const MAX_CLOCK_SKEW_NS: i64 = 1_000_000_000;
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

/// The newest frame from the stream, tightly packed.
struct Latest {
    buffer: gst::Buffer,
    info: VideoInfo,
    /// CLOCK_MONOTONIC ns when it was captured.
    host_ns: i64,
    /// Counts frames, so the pusher knows whether this one is new.
    seq: u64,
}

/// State shared by the PipeWire thread, the portal and the recorder.
struct Shared {
    fps: u32,
    format: Mutex<Option<VideoInfo>>,
    format_changed: Condvar,
    recorder: OnceLock<Arc<Recorder>>,
    cursor: Mutex<Option<CursorLog>>,
    latest: Mutex<Option<Latest>>,
    /// Tells the pusher thread to end.
    stop_pushing: AtomicBool,
    streaming: AtomicBool,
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

    /// The time between two frames at the recording's fps, in ns.
    fn interval_ns(&self) -> u64 {
        1_000_000_000 / u64::from(self.fps.max(1))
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
}

impl Handler {
    /// Copies `frame` into [`Shared::latest`] for the pusher, replacing
    /// the one there: the newest frame always wins (the pusher limits the
    /// rate), so the last frame of a burst is the one that stays.
    fn keep_frame(&self, frame: &Frame<'_>, host_ns: i64) {
        let info = frame.info;
        let row = info.width as usize * 4;
        let mut data = Vec::with_capacity(row * info.height as usize);
        for y in 0..info.height as usize {
            data.extend_from_slice(&frame.data[y * frame.stride..][..row]);
        }
        let Ok(mut latest) = self.shared.latest.lock() else {
            return;
        };
        let seq = latest.as_ref().map_or(0, |l| l.seq) + 1;
        *latest = Some(Latest {
            buffer: gst::Buffer::from_mut_slice(data),
            info,
            host_ns,
            seq,
        });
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
            self.keep_frame(frame, host);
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
            // Paused (no link right now) is not an end: an idle or
            // renegotiating stream does that too. The portal's Closed
            // signal reports a share the user stopped.
            _ => {}
        }
    }
}

/// Feeds `appsrc` until [`Shared::stop_pushing`]: every new frame once,
/// with its capture time, and the last frame again whenever no new one
/// came for a frame interval. Each buffer lasts one interval.
fn push_frames(shared: &Shared, appsrc: &gst_app::AppSrc, info: VideoInfo) {
    let interval = shared.interval_ns();
    let tick = Duration::from_nanos(interval / 2);
    let max_queued = MAX_QUEUED_FRAMES * u64::from(info.width) * u64::from(info.height) * 4;
    let mut last: Option<(gst::Buffer, u64)> = None;
    let mut seen_seq = 0;
    while !shared.stop_pushing.load(Ordering::SeqCst) {
        std::thread::sleep(tick);
        if appsrc.current_state() != gst::State::Playing {
            continue;
        }
        let Some(base) = appsrc.base_time().map(|b| b.nseconds()) else {
            continue;
        };
        let Some(now) = u64::try_from(now_ns())
            .ok()
            .and_then(|n| n.checked_sub(base))
        else {
            continue;
        };
        let last_pts = last.as_ref().map(|(_, pts)| *pts);
        // One frame per interval.
        if last_pts.is_some_and(|pts| now < pts + interval)
            || appsrc.current_level_bytes() > max_queued
        {
            continue;
        }
        let new = shared.latest.lock().ok().and_then(|l| {
            l.as_ref()
                .filter(|l| l.seq != seen_seq)
                .map(|l| (l.buffer.clone(), l.info, l.host_ns, l.seq))
        });
        let next = match new {
            Some((buffer, frame_info, host_ns, seq)) => {
                seen_seq = seq;
                if (frame_info.width, frame_info.height) == (info.width, info.height) {
                    // Its capture time, unless that is before the pipeline
                    // started or not after the previous frame.
                    let captured = u64::try_from(host_ns)
                        .ok()
                        .and_then(|h| h.checked_sub(base));
                    let pts = match (captured, last_pts) {
                        (Some(c), Some(prev)) => c.max(prev + interval).min(now),
                        (Some(c), None) => c,
                        (None, _) => now,
                    };
                    Some((buffer, pts))
                } else {
                    eprintln!(
                        "bixat_screen_recorder: the shared screen is now {}x{}, not \
                         {}x{}; repeating the last frame",
                        frame_info.width, frame_info.height, info.width, info.height
                    );
                    last.as_ref().map(|(b, _)| (b.clone(), now))
                }
            }
            // The screen didn't change: repeat the last frame.
            None => last.as_ref().map(|(b, _)| (b.clone(), now)),
        };
        let Some((mut buffer, pts)) = next else {
            continue;
        };
        {
            let b = buffer.make_mut();
            b.set_pts(gst::ClockTime::from_nseconds(pts));
            b.set_duration(gst::ClockTime::from_nseconds(interval));
        }
        if appsrc.push_buffer(buffer.clone()).is_ok() {
            last = Some((buffer, pts));
        }
    }
}

/// The cursor track for a session in `mode`: a [`CursorLog`] when the
/// cursor comes as metadata, else nothing to log (the file stays empty).
/// The bool is `cursor_embedded`.
fn cursor_track(
    path: Option<&str>,
    mode: CursorMode,
    pauses: Arc<PauseClock>,
) -> anyhow::Result<(Option<CursorLog>, bool)> {
    let embedded = mode == CursorMode::EMBEDDED;
    let Some(path) = path else {
        return Ok((None, embedded));
    };
    let writer = CursorTrackWriter::create(path)
        .map_err(|e| err(ErrorCode::Failed, e))?
        .with_pauses(pauses);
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
    pusher: Option<JoinHandle<()>>,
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

    fn stop_pusher(&mut self) {
        self.shared.stop_pushing.store(true, Ordering::SeqCst);
        if let Some(pusher) = self.pusher.take() {
            let _ = pusher.join();
        }
    }

    /// Stops the stream, closes the session and flushes the cursor track.
    pub(crate) fn close(mut self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        self.stop_pusher();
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

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop_pusher();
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
    let pauses = Arc::new(PauseClock::new());
    let (cursor, cursor_embedded) = cursor_track(
        config.cursor_track_path.as_deref(),
        source.cursor_mode,
        pauses.clone(),
    )?;
    let shared = Arc::new(Shared {
        fps: config.fps,
        format: Mutex::new(None),
        format_changed: Condvar::new(),
        recorder: OnceLock::new(),
        cursor: Mutex::new(cursor),
        latest: Mutex::new(None),
        stop_pushing: AtomicBool::new(false),
        streaming: AtomicBool::new(false),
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
        }),
    )
    .map_err(|e| err(ErrorCode::Failed, e))?;
    let mut capture = Capture {
        pusher: None,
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
    capture.pusher = Some(
        std::thread::Builder::new()
            .name("bixat-wayland-frames".into())
            .spawn({
                let shared = shared.clone();
                let appsrc = appsrc.clone();
                move || push_frames(&shared, &appsrc, info)
            })
            .map_err(|e| {
                err(
                    ErrorCode::Failed,
                    format!("cannot start the frame thread: {e}"),
                )
            })?,
    );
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
            pauses,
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
        let (log, embedded) =
            cursor_track(Some(&path), CursorMode::EMBEDDED, Default::default()).unwrap();
        assert!(log.is_none());
        assert!(embedded);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn metadata_mode_logs_the_cursor() {
        let path = temp_path("metadata");
        let (log, embedded) =
            cursor_track(Some(&path), CursorMode::METADATA, Default::default()).unwrap();
        assert!(log.is_some());
        assert!(!embedded);
    }

    #[test]
    fn no_track_path_writes_nothing() {
        let (log, embedded) = cursor_track(None, CursorMode::HIDDEN, Default::default()).unwrap();
        assert!(log.is_none());
        assert!(!embedded);
        let (_, embedded) = cursor_track(None, CursorMode::EMBEDDED, Default::default()).unwrap();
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
            capture_keys: false,
        }
    }

    /// Recordings whose timing is checked run one at a time: the pusher
    /// thread's wake-ups are what the durations depend on, and parallel
    /// recordings (each encoding with x264) delay them.
    static TIMING: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TIMING.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the test source (pw_test_source.rs) through `record`.
    fn record_test_source(
        name: &str,
        damage_only: bool,
    ) -> Option<(RecordingConfig, Arc<Recorder>, Capture, TestSource)> {
        let (Some(source_remote), Some(fd)) = (test_remote(), test_remote()) else {
            return None;
        };
        pipeline::init().unwrap();
        let source = if damage_only {
            TestSource::start_damage_only(source_remote)
        } else {
            TestSource::start(source_remote)
        };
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
        let _serial = serial();
        let Some((config, recorder, capture, _source)) = record_test_source("record", false) else {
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
            // {"t":…,"x":…,"y":0.500000,"k":"arrow"}: y = 120 / 240.
            assert!(line.ends_with(r#","y":0.500000,"k":"arrow"}"#), "{line}");
            let t: f64 = line[5..line.find(",").unwrap()].parse().unwrap();
            assert!(t >= 0.0 && t >= last_t && t < 2.5, "{line}");
            last_t = t;
            let x: f64 = line[line.find("\"x\":").unwrap() + 4..line.find(",\"y").unwrap()]
                .parse()
                .unwrap();
            assert!((10.0 / 320.0..110.0 / 320.0).contains(&x), "{line}");
        }
    }

    /// The MP4's duration in ms, read back with GStreamer.
    fn file_duration_ms(path: &str) -> f64 {
        use gstreamer_pbutils as pbutils;
        let uri = gst::glib::filename_to_uri(path, None).unwrap();
        let info = pbutils::Discoverer::new(gst::ClockTime::from_seconds(15))
            .unwrap()
            .discover_uri(&uri)
            .unwrap();
        info.duration().unwrap().nseconds() as f64 / 1e6
    }

    #[test]
    fn damage_only_screen_starts_and_is_recorded_to_the_end() {
        let _serial = serial();
        // One frame when the stream starts (before the pipeline plays),
        // then nothing until `send_frame`, like an idle desktop.
        let Some((config, recorder, capture, source)) = record_test_source("idle", true) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!capture.ended_by_system(), "an idle screen is not the end");
        source.send_frame();
        std::thread::sleep(Duration::from_millis(1000));
        recorder.request_stop();
        recorder.run().unwrap();
        assert!(!capture.ended_by_system());
        capture.close();
        pipeline::remux_to_mp4(&config.output_path).unwrap();

        // The span is measured on the recorder's own clock: from its first
        // frame to the moment it handled the stop request. Timing the call
        // from outside also counts however long the bus thread took to get
        // scheduled, which varies with machine load.
        let first = recorder.first_frame_host_time().unwrap();
        let stopped = recorder.stop_host_time().unwrap();
        let expected = (stopped - first) * 1000.0;
        // The last buffer starts at most one interval before the stop and
        // lasts one interval (so the end is within one interval of the
        // stop), and the pusher only wakes every half interval; the margin
        // covers it being scheduled late, which `TIMING` keeps rare.
        let interval = 1000.0 / f64::from(config.fps);
        let tolerance = interval + interval / 2.0 + 15.0;
        let duration = recorder.duration_ms() as f64;
        assert!(
            (duration - expected).abs() <= tolerance,
            "duration {duration} ms, recorded for {expected:.1} ms (tolerance {tolerance:.1})"
        );
        let file = file_duration_ms(&config.output_path);
        // The encoder and muxer may end the file a few frames early (up to
        // 2 frames measured with one CPU, 2.4 on a CI runner), so the file gets a wider
        // margin; an idle screen that was not repeated would be about
        // 2500 ms short.
        let file_tolerance = tolerance + 2.0 * interval;
        assert!(
            (file - expected).abs() <= file_tolerance,
            "file {file:.1} ms, recorded for {expected:.1} ms, recorder said {duration} ms (tolerance {file_tolerance:.1})"
        );
    }

    /// The grey level (R of RGBx) at the centre of the video's last frame.
    fn last_frame_grey(path: &str) -> u8 {
        let pipeline = gst::parse::launch(&format!(
            "filesrc location={path} ! decodebin ! videoconvert \
             ! video/x-raw,format=RGBx ! appsink name=sink sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = pipeline
            .by_name("sink")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let mut last = None;
        while let Ok(sample) = sink.pull_sample() {
            last = Some(sample);
        }
        pipeline.set_state(gst::State::Null).unwrap();
        let sample = last.expect("decoded frames");
        let buffer = sample.buffer().unwrap().map_readable().unwrap();
        let centre = ((HEIGHT / 2 * WIDTH + WIDTH / 2) * 4) as usize;
        buffer[centre]
    }

    #[test]
    fn the_last_frame_of_a_burst_is_the_one_repeated() {
        let _serial = serial();
        let Some((config, recorder, capture, source)) = record_test_source("burst", true) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(1000));
        // Three frames well within one interval (33 ms), then idle.
        source.send_burst(&[0x20, 0x60, 0xe0]);
        std::thread::sleep(Duration::from_millis(1500));
        recorder.request_stop();
        recorder.run().unwrap();
        capture.close();
        pipeline::remux_to_mp4(&config.output_path).unwrap();
        let grey = last_frame_grey(&config.output_path);
        // H.264 is lossy; the burst's greys are far apart.
        assert!(
            grey.abs_diff(0xe0) <= 12,
            "last frame grey {grey:#x}, want 0xe0"
        );
    }

    #[test]
    fn only_the_system_ends_the_recording() {
        let _serial = serial();
        let Some((config, recorder, capture, source)) = record_test_source("gone", false) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(500));
        // The source going away pauses the stream: not an end by itself
        // (the portal's Closed signal is).
        drop(source);
        std::thread::sleep(Duration::from_millis(3000));
        assert!(!capture.ended_by_system());
        // What the portal's Closed signal or a stream error does:
        capture.shared.end_by_system("test");
        let ending = recorder.run().unwrap();
        assert!(matches!(ending, pipeline::Ending::Stopped));
        assert!(capture.ended_by_system());
        capture.close();
        pipeline::remux_to_mp4(&config.output_path).unwrap();
        assert!(
            recorder.duration_ms() >= 3000,
            "{} ms",
            recorder.duration_ms()
        );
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

//! Linux backend: GStreamer, with `ximagesrc` on X11 and the ScreenCast
//! portal's PipeWire stream (fed through `appsrc`) on Wayland.
//!
//! `start_recording` builds the pipeline (pipeline.rs), plays it and waits
//! for the first frame, then hands it to a thread that handles the bus
//! until `stop_recording` (EOS) or a source failure. After EOS the
//! fragmented MP4 is remuxed into a normal one.
//!
//! `exclude_this_app` is ignored on X11: ximagesrc reads the composed
//! screen and can't leave windows out. The app hides its windows instead.
//! On Wayland the portal's dialog decides what is shared (`display_id` is
//! ignored too); the cursor comes as metadata and is written to the cursor
//! track (wayland.rs). On X11 x11_cursor.rs writes the cursor track from
//! its own X connection.
//!
//! Pausing keeps the capture running: pipeline.rs drops the frames and
//! audio captured while paused and moves later ones back, so the file has
//! no gap.

mod audio;
mod cursor_log;
mod encoders;
mod pipeline;
mod portal;
mod pw_stream;
mod session;
mod spa_pod;
mod wayland;
mod x11;
mod x11_cursor;

use super::common::bitrate::{default_kbps, fit_resolution};
use super::common::pause::PauseClock;
use super::common::{emit_ended, err, ErrorCode};
use crate::api::recorder::{AudioMode, DisplayInfo, RecordingConfig, RecordingResult};
use crate::desktop::cursor_input::MonitorRect;
use gstreamer as gst;
use pipeline::{EncodeSpec, Ending, Recorder};
use session::SessionKind;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use x11_cursor::X11CursorTracker;

struct Recording {
    recorder: Arc<Recorder>,
    thread: JoinHandle<anyhow::Result<RecordingResult>>,
}

static RECORDING: Mutex<Option<Recording>> = Mutex::new(None);

fn x11_ready() -> bool {
    session::kind() == SessionKind::X11 && pipeline::init().is_ok()
}

pub(crate) fn is_supported() -> bool {
    match session::kind() {
        SessionKind::X11 => x11_ready() && x11::screen().is_ok(),
        SessionKind::Wayland => wayland::supported(),
        SessionKind::Unknown => false,
    }
}

pub(crate) fn supported_audio() -> Vec<AudioMode> {
    let mut modes = vec![AudioMode::None];
    if pipeline::init().is_ok() && pipeline::available("pulsesrc") && audio::pulse_available() {
        modes.extend([AudioMode::System, AudioMode::Mic, AudioMode::Both]);
    }
    modes
}

pub(crate) fn get_displays() -> Vec<DisplayInfo> {
    if session::kind() == SessionKind::Wayland {
        // The portal's dialog lets the user pick the monitor.
        if !wayland::ready() {
            return Vec::new();
        }
        return vec![DisplayInfo {
            id: 0,
            title: "Chosen in system dialog".into(),
        }];
    }
    if !x11_ready() {
        return Vec::new();
    }
    let Ok((monitors, _, _)) = x11::screen() else {
        return Vec::new();
    };
    monitors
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

pub(crate) fn start_recording(config: RecordingConfig) -> anyhow::Result<()> {
    let mut slot = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?;
    if let Some(current) = slot.as_ref() {
        // A recording whose source failed and whose result was never
        // collected does not block a new one.
        if !current.thread.is_finished() {
            return Err(err(
                ErrorCode::AlreadyRecording,
                "a recording is in progress",
            ));
        }
        *slot = None;
    }
    let kind = session::kind();
    if kind == SessionKind::Unknown {
        return Err(err(
            ErrorCode::Unsupported,
            "no X11 or Wayland session (DISPLAY / WAYLAND_DISPLAY unset)",
        ));
    }
    pipeline::init()?;
    if config.output_path.is_empty() {
        return Err(err(ErrorCode::Failed, "output_path is empty"));
    }
    if config.fps == 0 || config.fps > 240 {
        return Err(err(
            ErrorCode::Failed,
            format!("fps must be 1–240, got {}", config.fps),
        ));
    }
    let started = if kind == SessionKind::Wayland {
        wayland::start(&config).map(|(recorder, capture)| (recorder, Some(capture), None))
    } else {
        start_x11(&config).map(|(recorder, tracker)| (recorder, None, tracker))
    };
    let (recorder, capture, tracker) = started?;
    // The system may have ended the capture while it started.
    if capture.as_ref().is_some_and(|c| c.ended_by_system()) {
        recorder.request_stop();
    }
    let cursor_embedded = capture
        .as_ref()
        .map_or(config.show_cursor, |c| c.cursor_embedded);
    let thread = std::thread::Builder::new()
        .name("bixat-recorder".into())
        .spawn({
            let recorder = recorder.clone();
            let path = config.output_path.clone();
            move || finish(&recorder, path, capture, tracker, cursor_embedded)
        })
        .map_err(|e| {
            recorder.abort();
            err(
                ErrorCode::Failed,
                format!("cannot start the recording thread: {e}"),
            )
        })?;
    *slot = Some(Recording { recorder, thread });
    Ok(())
}

/// Builds and starts the X11 pipeline for `config.display_id`, and the
/// cursor tracker when `config.cursor_track_path` is set.
fn start_x11(
    config: &RecordingConfig,
) -> anyhow::Result<(Arc<Recorder>, Option<X11CursorTracker>)> {
    let (monitors, root_w, root_h) = x11::screen().map_err(|e| {
        err(
            ErrorCode::Unsupported,
            format!("cannot open the X display: {e}"),
        )
    })?;
    let display = config.display_id.unwrap_or(0) as usize;
    let monitor = monitors
        .get(display)
        .ok_or_else(|| err(ErrorCode::Failed, format!("no display with id {display}")))?;
    let encoder = pipeline::check_elements(&["ximagesrc"], config.audio)?;

    let (startx, starty, endx, endy) = x11::crop(monitor, root_w, root_h);
    let (crop_w, crop_h) = (endx - startx + 1, endy - starty + 1);
    let (width, height) = fit_resolution(crop_w, crop_h, config.max_resolution);
    let source = ximagesrc(config, startx, starty, endx, endy)?;
    let pauses = Arc::new(PauseClock::new());
    let recorder = Arc::new(pipeline::build(
        source,
        &EncodeSpec {
            path: config.output_path.clone(),
            width,
            height,
            scale: (width, height) != (crop_w, crop_h),
            fps: config.fps,
            bitrate_kbps: config
                .bitrate_kbps
                .unwrap_or_else(|| default_kbps(width, height, config.fps)),
            encoder,
            audio: config.audio,
            pauses: pauses.clone(),
        },
    )?);
    // Before the pipeline plays, so the track covers the first frame; the
    // writer drops what came earlier.
    let tracker = config
        .cursor_track_path
        .as_deref()
        .map(|path| {
            let area = MonitorRect {
                x: f64::from(startx),
                y: f64::from(starty),
                width: f64::from(crop_w),
                height: f64::from(crop_h),
            };
            X11CursorTracker::start(path, area, config.capture_keys, pauses.clone())
        })
        .transpose()
        .map_err(|e| err(ErrorCode::Failed, format!("cursor track: {e}")))?;
    start_or_clean_up(&recorder, &config.output_path)?;
    if let (Some(tracker), Some(first)) = (&tracker, recorder.first_frame_host_time()) {
        tracker.set_first_frame(first);
    }
    Ok((recorder, tracker))
}

/// Starts `recorder`; if that fails nothing was recorded, so the (empty)
/// output file is removed.
fn start_or_clean_up(recorder: &Recorder, path: &str) -> anyhow::Result<()> {
    recorder.start().inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })
}

pub(crate) fn stop_recording() -> anyhow::Result<RecordingResult> {
    let recording = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?
        .take()
        .ok_or_else(|| err(ErrorCode::NotRecording, "no recording in progress"))?;
    recording.recorder.request_stop();
    recording
        .thread
        .join()
        .map_err(|_| err(ErrorCode::Failed, "the recording thread panicked"))?
}

pub(crate) fn pause_recording() -> anyhow::Result<()> {
    with_recorder(|r| r.pause())
}

pub(crate) fn resume_recording() -> anyhow::Result<()> {
    with_recorder(|r| r.resume())
}

fn with_recorder(f: impl FnOnce(&Recorder)) -> anyhow::Result<()> {
    let slot = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?;
    let recording = slot
        .as_ref()
        .ok_or_else(|| err(ErrorCode::NotRecording, "no recording in progress"))?;
    f(&recording.recorder);
    Ok(())
}

fn ximagesrc(
    config: &RecordingConfig,
    startx: u32,
    starty: u32,
    endx: u32,
    endy: u32,
) -> anyhow::Result<gst::Element> {
    let mut builder = gst::ElementFactory::make("ximagesrc")
        .property("show-pointer", config.show_cursor)
        // Full frames: damage tracking with a crop region is unreliable.
        .property("use-damage", false)
        .property("startx", startx)
        .property("starty", starty)
        .property("endx", endx)
        .property("endy", endy);
    if let Ok(display) = std::env::var("DISPLAY") {
        builder = builder.property("display-name", display);
    }
    builder
        .build()
        .map_err(|e| err(ErrorCode::Failed, format!("ximagesrc: {e}")))
}

/// The recording thread: runs until stop or source loss, then finalizes.
fn finish(
    recorder: &Recorder,
    path: String,
    capture: Option<wayland::Capture>,
    tracker: Option<X11CursorTracker>,
    cursor_embedded: bool,
) -> anyhow::Result<RecordingResult> {
    let ending = recorder.run();
    if let Some(tracker) = tracker {
        tracker.stop();
    }
    // Read before closing: closing disconnects the stream itself.
    let stopped_by_system = capture.as_ref().is_some_and(|c| c.ended_by_system());
    if let Some(capture) = capture {
        capture.close();
    }
    let ending = ending?;
    // The fragmented MP4 stays if remuxing fails: it plays too.
    if let Err(e) = pipeline::remux_to_mp4(&path) {
        eprintln!("bixat_screen_recorder: {e}; kept the fragmented MP4");
    }
    let result = RecordingResult {
        path,
        duration_ms: recorder.duration_ms(),
        width: recorder.width,
        height: recorder.height,
        has_audio: recorder.has_audio,
        first_frame_host_time: recorder.first_frame_host_time(),
        cursor_embedded,
    };
    if stopped_by_system {
        emit_ended("stopped_by_system");
    } else if let Ending::SourceLost(why) = ending {
        eprintln!("bixat_screen_recorder: capture ended: {why}");
        emit_ended("source_closed");
    }
    Ok(result)
}

/// `CLOCK_MONOTONIC` in seconds (GStreamer's system clock uses the same).
pub(crate) fn host_time_now() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return 0.0;
    }
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

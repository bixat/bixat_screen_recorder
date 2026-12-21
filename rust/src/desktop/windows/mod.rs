//! Windows backend: Windows.Graphics.Capture + Media Foundation + WASAPI.
//!
//! `start_recording` spawns one recording thread that owns every COM object
//! (capture session, sink writer, audio threads). It samples the newest
//! captured frame at a constant `fps` (static screens still advance the
//! clock), timestamps on the QueryPerformanceCounter clock relative to the
//! first frame, and pulls audio up to "now" on each tick. `stop_recording`
//! signals the thread and joins it; it finalizes and remuxes the file.
//! While paused (`pause_recording`) the clock stops: no frames are written
//! and captured audio is thrown away, so the video continues without a gap
//! on resume.
//! With `cursor_track_path`, cursor.rs samples the cursor and hooks clicks
//! while recording.

mod audio;
mod capture;
mod cursor;
mod encoder;
mod exclude;
mod support;

use super::common::bitrate::default_kbps;
use super::common::pause::PauseClock;
use super::common::{emit_ended, err, ErrorCode};
use crate::api::recorder::{AudioMode, DisplayInfo, RecordingConfig, RecordingResult};
use audio::{AudioInput, SAMPLE_RATE};
use capture::{Capture, CaptureShared};
use cursor::CursorTracker;
use encoder::{Encoder, EncoderConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use support::{Com, MediaFoundation};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// How long to wait for the first frame before giving up.
const FIRST_FRAME_TIMEOUT_SECS: f64 = 10.0;

struct Recording {
    stop: Arc<AtomicBool>,
    pauses: Arc<PauseClock>,
    thread: JoinHandle<anyhow::Result<RecordingResult>>,
}

static RECORDING: Mutex<Option<Recording>> = Mutex::new(None);

pub(crate) fn is_supported() -> bool {
    support::is_supported()
}

pub(crate) fn supported_audio() -> Vec<AudioMode> {
    support::supported_audio()
}

pub(crate) fn get_displays() -> Vec<DisplayInfo> {
    support::get_displays()
}

pub(crate) fn start_recording(config: RecordingConfig) -> anyhow::Result<()> {
    let mut slot = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?;
    if let Some(current) = slot.as_ref() {
        // A recording the OS ended (display unplugged) whose result was
        // never collected does not block a new one.
        if !current.thread.is_finished() {
            return Err(err(
                ErrorCode::AlreadyRecording,
                "a recording is in progress",
            ));
        }
        *slot = None;
    }
    if !is_supported() {
        return Err(err(
            ErrorCode::Unsupported,
            "needs Windows 10 2004 (build 19041) or later with Media Foundation and Graphics Capture",
        ));
    }
    if config.output_path.is_empty() {
        return Err(err(ErrorCode::Failed, "output_path is empty"));
    }
    if config.fps == 0 || config.fps > 240 {
        return Err(err(
            ErrorCode::Failed,
            format!("fps must be 1–240, got {}", config.fps),
        ));
    }
    let display = config.display_id.unwrap_or(0) as usize;
    if display >= support::monitors().len() {
        return Err(err(
            ErrorCode::Failed,
            format!("no display with id {display}"),
        ));
    }

    let stop = Arc::new(AtomicBool::new(false));
    let pauses = Arc::new(PauseClock::new());
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("bixat-recorder".into())
        .spawn({
            let stop = stop.clone();
            let pauses = pauses.clone();
            move || record(config, display, &stop, pauses, ready_tx)
        })?;
    match ready_rx.recv() {
        Ok(Ok(())) => {
            *slot = Some(Recording {
                stop,
                pauses,
                thread,
            });
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => match thread.join() {
            Ok(Err(e)) => Err(e),
            _ => Err(err(
                ErrorCode::Failed,
                "the recording thread ended during start",
            )),
        },
    }
}

pub(crate) fn stop_recording() -> anyhow::Result<RecordingResult> {
    let recording = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?
        .take()
        .ok_or_else(|| err(ErrorCode::NotRecording, "no recording in progress"))?;
    recording.stop.store(true, Ordering::SeqCst);
    recording
        .thread
        .join()
        .map_err(|_| err(ErrorCode::Failed, "the recording thread panicked"))?
}

pub(crate) fn pause_recording() -> anyhow::Result<()> {
    with_pauses(|p| p.pause(host_time_now()))
}

pub(crate) fn resume_recording() -> anyhow::Result<()> {
    with_pauses(|p| p.resume(host_time_now()))
}

fn with_pauses(f: impl FnOnce(&PauseClock) -> bool) -> anyhow::Result<()> {
    let slot = RECORDING
        .lock()
        .map_err(|_| err(ErrorCode::Failed, "recorder state is poisoned"))?;
    let recording = slot
        .as_ref()
        .ok_or_else(|| err(ErrorCode::NotRecording, "no recording in progress"))?;
    f(&recording.pauses);
    Ok(())
}

/// Everything set up by [`record`] before it reports "started".
struct Pipeline {
    capture: Capture,
    shared: Arc<CaptureShared>,
    encoder: Encoder,
    audio: Option<AudioInput>,
    /// Writes the cursor track when `cursor_track_path` is set.
    cursor: Option<CursorTracker>,
    pauses: Arc<PauseClock>,
    fps: u32,
}

fn setup(
    config: &RecordingConfig,
    display: usize,
    pauses: Arc<PauseClock>,
) -> anyhow::Result<Pipeline> {
    let monitors = support::monitors();
    let monitor = monitors
        .get(display)
        .ok_or_else(|| err(ErrorCode::Failed, format!("no display with id {display}")))?;
    let shared = Arc::new(CaptureShared::default());
    let capture = Capture::new(
        monitor,
        config.show_cursor,
        config.max_resolution,
        config.fps,
        shared.clone(),
    )
    .map_err(|e| err(ErrorCode::Failed, format!("screen capture: {e}")))?;
    let audio = AudioInput::start(config.audio).map_err(|e| err(ErrorCode::Failed, e))?;
    let encoder = Encoder::create(EncoderConfig {
        path: config.output_path.clone(),
        width: capture.width,
        height: capture.height,
        fps: config.fps,
        bitrate_kbps: config
            .bitrate_kbps
            .unwrap_or_else(|| default_kbps(capture.width, capture.height, config.fps)),
        audio: audio.is_some(),
    })?;
    let cursor = config
        .cursor_track_path
        .as_deref()
        .map(|path| {
            CursorTracker::start(
                path,
                monitor.handle,
                config.exclude_this_app,
                config.capture_keys,
                pauses.clone(),
            )
        })
        .transpose()
        .map_err(|e| err(ErrorCode::Failed, format!("cursor track: {e}")))?;
    // Last: frames (and the video's time 0) only start once everything else
    // is ready, so slow encoder/audio setup doesn't count as recording time.
    capture
        .begin()
        .map_err(|e| err(ErrorCode::Failed, format!("screen capture: {e}")))?;
    Ok(Pipeline {
        capture,
        shared,
        encoder,
        audio,
        cursor,
        pauses,
        fps: config.fps,
    })
}

/// The recording thread.
fn record(
    config: RecordingConfig,
    display: usize,
    stop: &AtomicBool,
    pauses: Arc<PauseClock>,
    ready: mpsc::Sender<anyhow::Result<()>>,
) -> anyhow::Result<RecordingResult> {
    let _com = Com::init();
    let _mf = match MediaFoundation::start() {
        Ok(mf) => mf,
        Err(e) => {
            let _ = ready.send(Err(err(
                ErrorCode::Unsupported,
                format!("Media Foundation: {e}"),
            )));
            return Err(err(
                ErrorCode::Unsupported,
                "Media Foundation is unavailable",
            ));
        }
    };
    // Before the capture starts, so the first frame already hides them.
    let excluded = config.exclude_this_app.then(exclude::exclude_own_windows);
    let mut pipeline = match setup(&config, display, pauses) {
        Ok(p) => p,
        Err(e) => {
            let message = e.to_string();
            let _ = ready.send(Err(e));
            let _ = std::fs::remove_file(&config.output_path);
            return Err(anyhow::anyhow!(message));
        }
    };
    let _ = ready.send(Ok(()));

    let mut written = 0u64;
    let outcome = encode_loop(&mut pipeline, stop, &mut written);
    let source_closed = pipeline.shared.closed.load(Ordering::SeqCst);
    let (width, height) = (pipeline.capture.width, pipeline.capture.height);
    let Pipeline {
        capture,
        shared,
        encoder,
        audio,
        cursor,
        ..
    } = pipeline;
    if let Some(cursor) = cursor {
        cursor.stop();
    }
    drop(capture);
    drop(audio);
    let has_audio = encoder.has_audio();
    let fragmented = encoder.fragmented();
    let finished = encoder.finish();
    if let Some(excluded) = excluded {
        excluded.restore();
    }

    if outcome.is_err() && written == 0 {
        // Nothing was recorded: don't leave an empty or broken file behind.
        // With frames, the partial (fragmented) file is kept.
        let _ = std::fs::remove_file(&config.output_path);
    }
    let result = match (outcome, finished) {
        (Ok(()), Ok(())) => {
            let frames = written;
            // The fragmented MP4 stays if remuxing fails: it plays too.
            if fragmented {
                if let Err(e) = encoder::remux_to_mp4(&config.output_path) {
                    eprintln!("bixat_screen_recorder: {e}; kept the fragmented MP4");
                }
            }
            let first = shared.first_frame_time.lock().ok().and_then(|t| *t);
            Ok(RecordingResult {
                path: config.output_path.clone(),
                duration_ms: frames * 1000 / u64::from(config.fps),
                width,
                height,
                has_audio,
                first_frame_host_time: first,
                // WGC draws the cursor into the frames when asked to. The
                // cursor track is written either way.
                cursor_embedded: config.show_cursor,
            })
        }
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(err(ErrorCode::Failed, format!("finalizing the MP4: {e}"))),
    };
    if source_closed {
        emit_ended("source_closed");
    }
    result
}

/// Writes frames (and audio) until `stop` or the source closes. `written`
/// is the number of video frames in the file, also when this fails.
fn encode_loop(p: &mut Pipeline, stop: &AtomicBool, written: &mut u64) -> anyhow::Result<()> {
    let start = host_time_now();
    // Wait for the first frame.
    let first = loop {
        let first = p.shared.first_frame_time.lock().ok().and_then(|t| *t);
        let has_frame = p.shared.latest.lock().map(|l| l.is_some()).unwrap_or(false);
        if let (Some(first), true) = (first, has_frame) {
            break first;
        }
        if p.shared.closed.load(Ordering::SeqCst)
            || host_time_now() - start > FIRST_FRAME_TIMEOUT_SECS
        {
            let detail = p
                .shared
                .error
                .lock()
                .ok()
                .and_then(|e| e.clone())
                .unwrap_or_default();
            return Err(err(
                ErrorCode::Failed,
                format!("no frames from the screen capture {detail}"),
            ));
        }
        // A stop before the first frame still waits for it (bounded above),
        // so even very short recordings are valid files.
        std::thread::sleep(Duration::from_millis(2));
    };
    if let Some(audio) = &p.audio {
        audio.clear();
    }
    if let Some(cursor) = &p.cursor {
        cursor.set_first_frame(first);
    }

    let fps = u64::from(p.fps);
    let frame_duration = 10_000_000 / fps as i64;
    let mut next: u64 = 0;
    let mut audio_frames: u64 = 0;
    loop {
        let finishing = stop.load(Ordering::SeqCst) || p.shared.closed.load(Ordering::SeqCst);
        let host = host_time_now();
        if !finishing && p.pauses.is_paused_at(host) {
            // The clock stands still; what is heard meanwhile is not kept.
            if let Some(audio) = &p.audio {
                audio.clear();
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        // Time in the video: host time minus the time spent paused.
        let now = host - p.pauses.paused_between(first, host);
        let due = first + next as f64 / fps as f64;
        if !finishing && now < due {
            std::thread::sleep(Duration::from_secs_f64((due - now).min(0.005)));
            continue;
        }
        if finishing && *written > 0 {
            break;
        }
        // Fell behind (slow encoder): skip ticks rather than queue them.
        // The very first frame is always at 0.
        let tick = if *written == 0 {
            0
        } else {
            next.max(((now - first) * fps as f64).floor().max(0.0) as u64)
        };
        // Clone the pointer and release the lock before encoding, so the
        // capture callback never waits on the encoder.
        let latest = p
            .shared
            .latest
            .lock()
            .map_err(|_| err(ErrorCode::Failed, "frame state is poisoned"))?
            .clone();
        if let Some(frame) = latest {
            p.encoder
                .write_video(&frame, tick as i64 * frame_duration, frame_duration)
                .map_err(|e| err(ErrorCode::Failed, format!("writing video: {e}")))?;
            *written = tick + 1;
        }
        next = tick + 1;
        if let Some(audio) = &p.audio {
            let until = ((now - first).max(0.0) * f64::from(SAMPLE_RATE)) as u64;
            write_audio(p, audio, &mut audio_frames, until)?;
        }
        if finishing {
            break;
        }
    }
    // Audio up to the end of the last video frame.
    if let Some(audio) = &p.audio {
        let end = *written * u64::from(SAMPLE_RATE) / fps;
        write_audio(p, audio, &mut audio_frames, end)?;
    }
    Ok(())
}

fn write_audio(p: &Pipeline, audio: &AudioInput, done: &mut u64, until: u64) -> anyhow::Result<()> {
    if until <= *done {
        return Ok(());
    }
    let pcm = audio.read((until - *done) as usize);
    let time = (*done as i128 * 10_000_000 / i128::from(SAMPLE_RATE)) as i64;
    p.encoder
        .write_audio(&pcm, time)
        .map_err(|e| err(ErrorCode::Failed, format!("writing audio: {e}")))?;
    *done = until;
    Ok(())
}

/// QueryPerformanceCounter in seconds (the clock of a capture frame's
/// `SystemRelativeTime`).
pub(crate) fn host_time_now() -> f64 {
    let mut counter = 0i64;
    let mut frequency = 0i64;
    // SAFETY: both pointers are valid, writable i64s. Both calls cannot fail
    // on Windows XP and later.
    unsafe {
        if QueryPerformanceCounter(&mut counter).is_err()
            || QueryPerformanceFrequency(&mut frequency).is_err()
            || frequency == 0
        {
            return 0.0;
        }
    }
    counter as f64 / frequency as f64
}

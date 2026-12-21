//! Desktop screen recorder API (Windows and Linux).
//!
//! macOS, iOS and Android record through the Swift/Kotlin method channel;
//! this crate is only built for Windows and Linux. On any other OS every
//! call reports `unsupported:`.
//!
//! Errors are `anyhow` messages that start with a code followed by `:`
//! (`unsupported:`, `encoder_missing:`, `already_recording:`, `cancelled:`,
//! `failed:`). The Dart side maps the code to `ScreenRecorderException.code`.

use crate::desktop;
use crate::frb_generated::StreamSink;

/// Which audio to record alongside the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    None,
    /// What the computer plays (loopback / the default sink's monitor).
    System,
    /// The default microphone.
    Mic,
    /// System audio and microphone mixed into one track.
    Both,
}

/// Options for a desktop recording.
#[derive(Debug, Clone)]
pub struct RecordingConfig {
    /// Absolute path of the `.mp4` file to write.
    pub output_path: String,
    /// Target frames per second.
    pub fps: u32,
    /// Display to capture; `None` captures the primary display.
    pub display_id: Option<u32>,
    pub show_cursor: bool,
    /// Downscale so the shorter side of the video is at most this many pixels
    /// (1080 = "1080p"). `None` keeps the native size.
    pub max_resolution: Option<u32>,
    /// H.264 bitrate. `None` picks one from the resolution and fps.
    pub bitrate_kbps: Option<u32>,
    pub audio: AudioMode,
    /// Keep this app's windows out of the video (Windows only; not possible
    /// on X11, and Wayland's portal lets the user pick what to share).
    pub exclude_this_app: bool,
    /// Where to write the cursor track (NDJSON, see `desktop::cursor_track`):
    /// pointer samples at 120 Hz and clicks on Windows and X11, the cursor
    /// metadata on Wayland. `None` tracks nothing.
    pub cursor_track_path: Option<String>,
    /// Also write keyboard shortcuts into the cursor track (needs
    /// `cursor_track_path`): `{"t":…,"key":"K","mods":["cmd","shift"]}`. Only
    /// presses with Ctrl, Alt or Win/Super held, and Esc and F1–F24, are
    /// written; typed characters, Shift-only presses and Enter, Tab, arrows
    /// and Backspace alone never are (the filter runs in the OS hook, before
    /// anything is queued). Ignored on Wayland, which has no global key
    /// events.
    pub capture_keys: bool,
}

#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub path: String,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    /// When the first frame was captured, in seconds on the same clock as
    /// [`host_time_now`].
    pub first_frame_host_time: Option<f64>,
    /// The cursor is drawn into the video (`show_cursor`, or Wayland
    /// without cursor metadata). On Wayland the cursor track then has no
    /// samples; Windows and X11 write it either way.
    pub cursor_embedded: bool,
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub id: u32,
    pub title: String,
}

/// Something the OS did to the capture on its own.
#[derive(Debug, Clone)]
pub enum CaptureEvent {
    /// The OS ended the capture (Wayland "Stop sharing", display unplugged).
    /// The recording is finalized as if `stop_recording` had been called.
    Ended { reason: String },
}

/// Registers the stream that receives [`CaptureEvent`]s. A new call replaces
/// the previous stream.
pub fn capture_events(sink: StreamSink<CaptureEvent>) {
    desktop::set_event_sink(sink);
}

/// Whether screen capture works on this OS (and OS version).
pub fn is_supported() -> bool {
    desktop::is_supported()
}

/// Audio modes this machine can record. Always contains [`AudioMode::None`].
pub fn supported_audio() -> Vec<AudioMode> {
    desktop::supported_audio()
}

pub fn get_displays() -> Vec<DisplayInfo> {
    desktop::get_displays()
}

pub fn start_recording(config: RecordingConfig) -> anyhow::Result<()> {
    desktop::start_recording(config)
}

/// Stops the recording, finalizes the MP4 and returns its details.
pub fn stop_recording() -> anyhow::Result<RecordingResult> {
    desktop::stop_recording()
}

/// Pauses the recording: nothing captured until [`resume_recording`] goes
/// into the file, and the video continues without a gap. Does nothing when
/// already paused; `not_recording:` when nothing is recording.
pub fn pause_recording() -> anyhow::Result<()> {
    desktop::pause_recording()
}

/// Resumes a paused recording. Does nothing when not paused;
/// `not_recording:` when nothing is recording.
pub fn resume_recording() -> anyhow::Result<()> {
    desktop::resume_recording()
}

/// Seconds on the clock used for `first_frame_host_time`: QueryPerformanceCounter
/// on Windows, `CLOCK_MONOTONIC` on Linux. 0 on other OSes.
pub fn host_time_now() -> f64 {
    desktop::host_time_now()
}

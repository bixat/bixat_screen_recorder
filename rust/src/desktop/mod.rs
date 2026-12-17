//! Platform backends behind `crate::api::recorder`.
//!
//! `windows` and `linux` are only compiled on their OS. Every other OS gets
//! `other`, which reports `unsupported:`. `common`, `cursor_track` and
//! `cursor_input` are plain Rust shared by all of them (error codes, the
//! capture-event sink, the cursor track file, the input trackers' tables).

pub(crate) mod common;
// The input trackers' OS-independent parts (Windows and X11).
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) mod cursor_input;
// The cursor track file, written by the Windows, X11 and Wayland backends.
// Its cursor-image matching is Wayland's alone.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) mod cursor_track;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(not(any(target_os = "windows", target_os = "linux")))]
use other as imp;
#[cfg(target_os = "windows")]
use windows as imp;

pub(crate) use common::set_event_sink;
pub(crate) use imp::{
    get_displays, host_time_now, is_supported, pause_recording, resume_recording, start_recording,
    stop_recording, supported_audio,
};

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod other {
    use super::common::{err, ErrorCode};
    use crate::api::recorder::{AudioMode, DisplayInfo, RecordingConfig, RecordingResult};

    pub(crate) fn is_supported() -> bool {
        false
    }
    pub(crate) fn supported_audio() -> Vec<AudioMode> {
        vec![AudioMode::None]
    }
    pub(crate) fn get_displays() -> Vec<DisplayInfo> {
        Vec::new()
    }
    pub(crate) fn start_recording(_config: RecordingConfig) -> anyhow::Result<()> {
        Err(err(
            ErrorCode::Unsupported,
            "the Rust recorder only runs on Windows and Linux",
        ))
    }
    pub(crate) fn stop_recording() -> anyhow::Result<RecordingResult> {
        Err(err(
            ErrorCode::Unsupported,
            "the Rust recorder only runs on Windows and Linux",
        ))
    }
    pub(crate) fn pause_recording() -> anyhow::Result<()> {
        Err(err(
            ErrorCode::Unsupported,
            "the Rust recorder only runs on Windows and Linux",
        ))
    }
    pub(crate) fn resume_recording() -> anyhow::Result<()> {
        pause_recording()
    }
    pub(crate) fn host_time_now() -> f64 {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_time_is_monotonic() {
        let a = host_time_now();
        let b = host_time_now();
        assert!(b >= a);
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            assert!(a > 0.0);
        }
    }

    #[test]
    fn none_audio_is_always_supported() {
        assert!(supported_audio().contains(&crate::api::recorder::AudioMode::None));
    }
}

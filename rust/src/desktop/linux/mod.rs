//! Linux backend (X11 / Wayland via GStreamer). Capture is not implemented
//! yet: everything but the clock reports `unsupported:`.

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
    Err(err(ErrorCode::Unsupported, "Linux screen capture is not implemented yet"))
}

pub(crate) fn stop_recording() -> anyhow::Result<RecordingResult> {
    Err(err(ErrorCode::Unsupported, "Linux screen capture is not implemented yet"))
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

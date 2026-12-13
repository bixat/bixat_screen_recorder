//! Windows backend (Windows.Graphics.Capture + Media Foundation). Capture is
//! not implemented yet: everything but the clock reports `unsupported:`.

use super::common::{err, ErrorCode};
use crate::api::recorder::{AudioMode, DisplayInfo, RecordingConfig, RecordingResult};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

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
    Err(err(ErrorCode::Unsupported, "Windows screen capture is not implemented yet"))
}

pub(crate) fn stop_recording() -> anyhow::Result<RecordingResult> {
    Err(err(ErrorCode::Unsupported, "Windows screen capture is not implemented yet"))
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

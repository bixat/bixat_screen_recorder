//! Plain Rust shared by every backend: error codes, the capture-event sink,
//! PCM mixing, bitrate/size rules and BGRA scaling.

// Used by the Windows backend (Linux mixes with GStreamer's audiomixer).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) mod audio_mix;
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) mod bitrate;
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) mod pause;
// Only Windows scales frames on the CPU.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) mod scale;

use crate::api::recorder::CaptureEvent;
use crate::frb_generated::StreamSink;
use std::sync::Mutex;

/// Prefix of every error message; Dart maps it to `ScreenRecorderException.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // the backends that use the other codes land in later changes
pub(crate) enum ErrorCode {
    Unsupported,
    EncoderMissing,
    AlreadyRecording,
    /// `stop_recording` while nothing is recording.
    NotRecording,
    Cancelled,
    Failed,
}

impl ErrorCode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::EncoderMissing => "encoder_missing",
            ErrorCode::AlreadyRecording => "already_recording",
            ErrorCode::NotRecording => "not_recording",
            ErrorCode::Cancelled => "cancelled",
            ErrorCode::Failed => "failed",
        }
    }
}

/// An error whose message is `"<code>: <message>"`.
pub(crate) fn err(code: ErrorCode, message: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("{}: {}", code.as_str(), message)
}

static EVENT_SINK: Mutex<Option<StreamSink<CaptureEvent>>> = Mutex::new(None);

pub(crate) fn set_event_sink(sink: StreamSink<CaptureEvent>) {
    if let Ok(mut slot) = EVENT_SINK.lock() {
        *slot = Some(sink);
    }
}

/// Sends `Ended { reason }` to Dart, if it is listening.
#[allow(dead_code)] // used by the backends once they can capture
pub(crate) fn emit_ended(reason: &str) {
    if let Ok(slot) = EVENT_SINK.lock() {
        if let Some(sink) = slot.as_ref() {
            let _ = sink.add(CaptureEvent::Ended {
                reason: reason.to_string(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_messages_start_with_their_code() {
        let cases = [
            (ErrorCode::Unsupported, "unsupported: x"),
            (ErrorCode::EncoderMissing, "encoder_missing: x"),
            (ErrorCode::AlreadyRecording, "already_recording: x"),
            (ErrorCode::NotRecording, "not_recording: x"),
            (ErrorCode::Cancelled, "cancelled: x"),
            (ErrorCode::Failed, "failed: x"),
        ];
        for (code, expected) in cases {
            assert_eq!(err(code, "x").to_string(), expected);
        }
    }
}

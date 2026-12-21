//! Live recordings on Windows. They need a desktop session with Graphics
//! Capture; where that (or an audio device) is missing they print why and
//! return early instead of failing.
#![cfg(windows)]

use bixat_screen_recorder::api::recorder::{
    host_time_now, is_supported, pause_recording, resume_recording, start_recording,
    stop_recording, supported_audio, AudioMode, RecordingConfig, RecordingResult,
};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFShutdown, MFStartup,
    MFSTARTUP_FULL, MF_MT_MAJOR_TYPE, MF_PD_DURATION, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// The recorder is a process-wide singleton: one test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn config(name: &str, audio: AudioMode) -> RecordingConfig {
    let path: PathBuf =
        std::env::temp_dir().join(format!("bixat_smoke_{name}_{}.mp4", std::process::id()));
    let _ = std::fs::remove_file(&path);
    RecordingConfig {
        output_path: path.to_string_lossy().into_owned(),
        fps: 30,
        display_id: None,
        show_cursor: true,
        max_resolution: Some(720),
        bitrate_kbps: None,
        audio,
        exclude_this_app: false,
        cursor_track_path: None,
        capture_keys: false,
    }
}

/// Starts a recording, or explains why this machine can't.
fn try_start(config: RecordingConfig) -> bool {
    if !is_supported() {
        println!("SKIPPED: is_supported() is false (no Graphics Capture / Media Foundation)");
        return false;
    }
    match start_recording(config) {
        Ok(()) => true,
        Err(e) if e.to_string().contains("screen capture") => {
            println!("SKIPPED: Graphics Capture unavailable here: {e}");
            false
        }
        Err(e) => panic!("start_recording failed: {e}"),
    }
}

fn record_for(config: RecordingConfig, seconds: f64) -> Option<(RecordingResult, f64)> {
    let started_at = host_time_now();
    if !try_start(config) {
        return None;
    }
    std::thread::sleep(Duration::from_secs_f64(seconds));
    match stop_recording() {
        Ok(r) => Some((r, started_at)),
        Err(e) if e.to_string().contains("no frames") => {
            println!("SKIPPED: the capture delivered no frames: {e}");
            None
        }
        Err(e) => panic!("stop_recording failed: {e}"),
    }
}

/// Duration (seconds) and whether there's an audio stream, read back with
/// Media Foundation.
fn probe(path: &str) -> (f64, bool) {
    // SAFETY: plain MF/COM calls on this thread with valid arguments.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).expect("MFStartup");
        let reader: IMFSourceReader =
            MFCreateSourceReaderFromURL(&HSTRING::from(path), None).expect("open recorded MP4");
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|v| u64::try_from(&v).ok())
            .unwrap_or(0);
        let mut has_audio = false;
        let mut i = 0;
        while let Ok(t) = reader.GetNativeMediaType(i, 0) {
            if t.GetGUID(&MF_MT_MAJOR_TYPE).ok() == Some(MFMediaType_Audio) {
                has_audio = true;
            }
            i += 1;
        }
        drop(reader);
        let _ = MFShutdown();
        (duration as f64 / 1e7, has_audio)
    }
}

#[test]
fn records_two_seconds() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((r, started_at)) = record_for(config("two", AudioMode::None), 2.0) else {
        return;
    };
    let seconds = r.duration_ms as f64 / 1000.0;
    assert!(
        (1.8..=2.4).contains(&seconds),
        "duration_ms = {}",
        r.duration_ms
    );
    assert!(r.width > 0 && r.width % 2 == 0, "width = {}", r.width);
    assert!(r.height > 0 && r.height % 2 == 0, "height = {}", r.height);
    let first = r.first_frame_host_time.expect("first_frame_host_time");
    assert!(
        (first - started_at).abs() < 1.0,
        "first frame {first}, start {started_at}"
    );
    let (file_seconds, _) = probe(&r.path);
    assert!(
        (1.6..=2.6).contains(&file_seconds),
        "file duration {file_seconds}"
    );
    assert!(!std::path::Path::new(&format!("{}.tmp", r.path)).exists());
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn pauses_leave_no_gap() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert!(pause_recording().is_err(), "pause without a recording");
    let audio = if supported_audio().contains(&AudioMode::Mic) {
        AudioMode::Mic
    } else {
        AudioMode::None
    };
    if !try_start(config("paused", audio)) {
        return;
    }
    std::thread::sleep(Duration::from_millis(1500));
    pause_recording().expect("pause_recording");
    pause_recording().expect("pausing twice does nothing");
    std::thread::sleep(Duration::from_millis(2000));
    resume_recording().expect("resume_recording");
    resume_recording().expect("resuming twice does nothing");
    std::thread::sleep(Duration::from_millis(1500));
    let r = match stop_recording() {
        Ok(r) => r,
        Err(e) if e.to_string().contains("no frames") => {
            println!("SKIPPED: the capture delivered no frames: {e}");
            return;
        }
        Err(e) => panic!("stop_recording failed: {e}"),
    };
    let seconds = r.duration_ms as f64 / 1000.0;
    assert!(
        (2.7..=3.5).contains(&seconds),
        "duration_ms = {} (the 2 s pause must not count)",
        r.duration_ms
    );
    let (file_seconds, has_audio) = probe(&r.path);
    assert!(
        (2.5..=3.6).contains(&file_seconds),
        "file duration {file_seconds}"
    );
    assert_eq!(has_audio, audio != AudioMode::None);
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn short_recording_under_one_second_is_valid() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((r, _)) = record_for(config("short", AudioMode::None), 0.4) else {
        return;
    };
    assert!(r.duration_ms > 0);
    let (file_seconds, _) = probe(&r.path);
    assert!(file_seconds > 0.0, "file duration {file_seconds}");
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn mic_with_silence_has_audio_track() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported_audio().contains(&AudioMode::Mic) {
        println!("SKIPPED: no microphone endpoint");
        return;
    }
    let Some((r, _)) = record_for(config("mic", AudioMode::Mic), 1.0) else {
        return;
    };
    assert!(r.has_audio);
    let (_, has_audio) = probe(&r.path);
    assert!(has_audio, "no audio stream in {}", r.path);
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn start_twice_is_already_recording() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let first = config("twice", AudioMode::None);
    let path = first.output_path.clone();
    if !try_start(first) {
        return;
    }
    let second = start_recording(config("twice2", AudioMode::None));
    let stopped = stop_recording();
    let e = second.expect_err("second start must fail");
    assert!(e.to_string().starts_with("already_recording:"), "{e}");
    if let Ok(r) = stopped {
        let _ = std::fs::remove_file(r.path);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn stop_when_idle_is_not_recording() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = stop_recording().expect_err("nothing is recording");
    assert!(e.to_string().starts_with("not_recording:"), "{e}");
}

/// Sends input events (absolute positions are 0–65535 over the primary
/// monitor).
fn send_mouse(
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
    x: i32,
    y: i32,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: x,
                dy: y,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    // SAFETY: one valid INPUT with its size.
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "SendInput");
}

/// The number after `"key":` in a cursor track line.
fn field(line: &str, key: &str) -> Option<f64> {
    let start = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &line[start..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[test]
fn click_is_logged() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    };
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = config("cursor", AudioMode::None);
    let track = format!("{}.cursor.ndjson", cfg.output_path);
    cfg.cursor_track_path = Some(track.clone());
    // The primary monitor (display_id None) is the one absolute input uses.
    if !try_start(cfg) {
        return;
    }
    send_mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, 32768, 32768);
    std::thread::sleep(Duration::from_millis(500));
    send_mouse(MOUSEEVENTF_LEFTDOWN, 0, 0);
    send_mouse(MOUSEEVENTF_LEFTUP, 0, 0);
    std::thread::sleep(Duration::from_millis(500));
    let r = match stop_recording() {
        Ok(r) => r,
        Err(e) if e.to_string().contains("no frames") => {
            println!("SKIPPED: the capture delivered no frames: {e}");
            return;
        }
        Err(e) => panic!("stop_recording failed: {e}"),
    };
    let text = std::fs::read_to_string(&track).expect("cursor track");
    let lines: Vec<&str> = text.lines().collect();
    let samples: Vec<&&str> = lines.iter().filter(|l| l.contains("\"k\":")).collect();
    // ~1 s at 120 Hz.
    assert!(samples.len() >= 60, "{} samples:\n{text}", samples.len());
    let clicks: Vec<&&str> = lines.iter().filter(|l| l.ends_with(",\"b\":0}")).collect();
    assert_eq!(clicks.len(), 1, "{text}");
    let click = clicks[0];
    for key in ["x", "y"] {
        let v = field(click, key).unwrap();
        assert!((v - 0.5).abs() < 0.01, "{key} of {click}");
    }
    let mut last_t = -1.0;
    for line in &lines {
        let t = field(line, "t").unwrap_or_else(|| panic!("no t in {line}"));
        assert!(t >= 0.0 && t >= last_t - 0.02, "{line}");
        last_t = last_t.max(t);
    }
    let _ = std::fs::remove_file(&r.path);
    let _ = std::fs::remove_file(&track);
}

#[test]
fn own_window_clicks_are_skipped_with_exclude_this_app() {
    use windows::core::w;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
        MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // A window of this process at (50, 50)–(250, 250) of the primary monitor.
    // SAFETY: a plain STATIC popup owned by this thread, destroyed below.
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("bixat test"),
            WS_POPUP | WS_VISIBLE,
            50,
            50,
            200,
            200,
            None,
            None,
            None,
            None,
        )
    }
    .expect("create the test window");
    // SAFETY: no arguments.
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    // Absolute input is 0–65535 over the primary monitor.
    let abs = |x: i32, y: i32| (x * 65536 / sw, y * 65536 / sh);

    let mut cfg = config("own_clicks", AudioMode::None);
    let track = format!("{}.cursor.ndjson", cfg.output_path);
    cfg.cursor_track_path = Some(track.clone());
    cfg.exclude_this_app = true;
    let started = try_start(cfg);
    if started {
        let (x, y) = abs(150, 150); // on the test window: skipped
        send_mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, x, y);
        std::thread::sleep(Duration::from_millis(200));
        send_mouse(MOUSEEVENTF_LEFTDOWN, 0, 0);
        send_mouse(MOUSEEVENTF_LEFTUP, 0, 0);
        std::thread::sleep(Duration::from_millis(200));
        let (x, y) = abs(sw * 3 / 4, sh * 3 / 4); // elsewhere: logged
        send_mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, x, y);
        std::thread::sleep(Duration::from_millis(200));
        send_mouse(MOUSEEVENTF_MIDDLEDOWN, 0, 0);
        send_mouse(MOUSEEVENTF_MIDDLEUP, 0, 0);
        std::thread::sleep(Duration::from_millis(300));
    }
    let stopped = started.then(stop_recording);
    // SAFETY: the window created above, on this thread.
    let _ = unsafe { DestroyWindow(window) };
    let r = match stopped {
        None => return,
        Some(Ok(r)) => r,
        Some(Err(e)) if e.to_string().contains("no frames") => {
            println!("SKIPPED: the capture delivered no frames: {e}");
            return;
        }
        Some(Err(e)) => panic!("stop_recording failed: {e}"),
    };
    let text = std::fs::read_to_string(&track).expect("cursor track");
    let clicks: Vec<&str> = text.lines().filter(|l| l.contains("\"b\":")).collect();
    assert_eq!(
        clicks.len(),
        1,
        "only the click outside the window:\n{text}"
    );
    assert!(clicks[0].ends_with(",\"b\":2}"), "{}", clicks[0]);
    let _ = std::fs::remove_file(&r.path);
    let _ = std::fs::remove_file(&track);
}

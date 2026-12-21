//! Live recordings on Linux X11. Run them on a virtual screen with a
//! PulseAudio null sink:
//!
//! ```text
//! tool/linux-test-env.sh cargo test --test linux_smoke -- --nocapture
//! ```
//!
//! Without an X server (or Pulse, for the audio test) they print why and
//! return early instead of failing.
#![cfg(target_os = "linux")]

use bixat_screen_recorder::api::recorder::{
    get_displays, host_time_now, is_supported, pause_recording, resume_recording, start_recording,
    stop_recording, supported_audio, AudioMode, RecordingConfig, RecordingResult,
};
use gstreamer as gst;
use gstreamer_pbutils as pbutils;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// The recorder is a process-wide singleton: one test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Set in the child process of `missing_encoder_reports_encoder_missing`.
const NO_H264_ENV: &str = "BIXAT_TEST_NO_H264";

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

fn supported() -> bool {
    if !is_supported() {
        println!("SKIPPED: is_supported() is false (no X11 display or GStreamer)");
        return false;
    }
    true
}

fn record_for(config: RecordingConfig, seconds: f64) -> Option<(RecordingResult, f64)> {
    if !supported() {
        return None;
    }
    let started_at = host_time_now();
    start_recording(config).expect("start_recording");
    std::thread::sleep(Duration::from_secs_f64(seconds));
    Some((stop_recording().expect("stop_recording"), started_at))
}

struct Probe {
    seconds: f64,
    width: u32,
    height: u32,
    audio_streams: usize,
}

/// Reads the MP4 back with GStreamer's discoverer.
fn probe(path: &str) -> Probe {
    gst::init().unwrap();
    let discoverer = pbutils::Discoverer::new(gst::ClockTime::from_seconds(15)).unwrap();
    let uri = gst::glib::filename_to_uri(path, None).unwrap();
    let info = discoverer.discover_uri(&uri).expect("discover the MP4");
    let video = info.video_streams();
    let video = video.first().expect("a video stream");
    Probe {
        seconds: info
            .duration()
            .map(|d| d.nseconds() as f64 / 1e9)
            .unwrap_or(0.0),
        width: video.width(),
        height: video.height(),
        audio_streams: info.audio_streams().len(),
    }
}

/// Whether the file is a normal (not fragmented) MP4: no `moof` box at the
/// top level.
fn is_fragmented(path: &str) -> bool {
    let data = std::fs::read(path).unwrap();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        if &data[at + 4..at + 8] == b"moof" {
            return true;
        }
        if size < 8 {
            break;
        }
        at += size;
    }
    false
}

#[test]
fn records_two_seconds_x11() {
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
    assert!(r.width.min(r.height) <= 720, "{}x{}", r.width, r.height);
    assert!(!r.has_audio);
    let first = r.first_frame_host_time.expect("first_frame_host_time");
    assert!(
        first >= started_at - 0.05 && first - started_at < 1.0,
        "first frame {first}, start {started_at}"
    );
    let p = probe(&r.path);
    assert!(
        (1.6..=2.6).contains(&p.seconds),
        "file duration {}",
        p.seconds
    );
    assert_eq!((p.width, p.height), (r.width, r.height));
    assert_eq!(p.audio_streams, 0);
    assert!(!is_fragmented(&r.path), "the file is still fragmented");
    assert!(!std::path::Path::new(&format!("{}.tmp", r.path)).exists());
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn pauses_leave_no_gap() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    // With audio when Pulse is there: both tracks must skip the pause.
    let audio = if supported_audio().contains(&AudioMode::Mic) {
        AudioMode::Mic
    } else {
        AudioMode::None
    };
    assert!(pause_recording().is_err(), "pause without a recording");
    start_recording(config("paused", audio)).expect("start_recording");
    std::thread::sleep(Duration::from_millis(1500));
    pause_recording().expect("pause_recording");
    pause_recording().expect("pausing twice does nothing");
    std::thread::sleep(Duration::from_millis(2000));
    resume_recording().expect("resume_recording");
    resume_recording().expect("resuming twice does nothing");
    std::thread::sleep(Duration::from_millis(1500));
    let r = stop_recording().expect("stop_recording");
    let seconds = r.duration_ms as f64 / 1000.0;
    assert!(
        (2.7..=3.5).contains(&seconds),
        "duration_ms = {} (the 2 s pause must not count)",
        r.duration_ms
    );
    let p = probe(&r.path);
    assert!(
        (2.5..=3.6).contains(&p.seconds),
        "file duration {}",
        p.seconds
    );
    assert_eq!(p.audio_streams, usize::from(audio != AudioMode::None));
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn stop_while_paused_ends_at_the_pause() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    start_recording(config("stop_paused", AudioMode::None)).expect("start_recording");
    std::thread::sleep(Duration::from_millis(1500));
    pause_recording().expect("pause_recording");
    std::thread::sleep(Duration::from_millis(1500));
    let r = stop_recording().expect("stop_recording");
    let seconds = r.duration_ms as f64 / 1000.0;
    assert!(
        (1.2..=2.0).contains(&seconds),
        "duration_ms = {}",
        r.duration_ms
    );
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn file_is_fragmented_while_recording() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    let c = config("fragmented", AudioMode::None);
    let path = c.output_path.clone();
    start_recording(c).expect("start_recording");
    // One 1 s fragment plus the muxer's 1 s latency.
    std::thread::sleep(Duration::from_millis(2500));
    let fragmented = is_fragmented(&path);
    let r = stop_recording().expect("stop_recording");
    assert!(fragmented, "no moof in {path} while recording");
    assert!(!is_fragmented(&r.path));
    let _ = std::fs::remove_file(&r.path);
}

/// `(width, height)` from a display title "Display 2 (640×480)".
fn title_size(title: &str) -> (u32, u32) {
    let inner = title.split('(').nth(1).unwrap().split(')').next().unwrap();
    let (w, h) = inner.split_once('×').unwrap();
    (w.parse().unwrap(), h.parse().unwrap())
}

/// A virtual XRandR monitor (`xrandr --setmonitor`), removed on drop. Only
/// added on the test X server (tool/linux-test-env.sh sets
/// `BIXAT_TEST_XVFB`): it would change a real desktop's monitor layout.
struct VirtualMonitor(&'static str);

impl VirtualMonitor {
    fn add(name: &'static str, geometry: &str) -> Self {
        // Xvfb's single output ("screen") has no primary flag; a real
        // desktop has one, and get_displays puts it first.
        let primary = std::process::Command::new("xrandr")
            .args(["--output", "screen", "--primary"])
            .status()
            .expect("run xrandr (install x11-xserver-utils)");
        assert!(primary.success(), "xrandr --primary failed");
        let status = std::process::Command::new("xrandr")
            .args(["--setmonitor", name, geometry, "none"])
            .status()
            .expect("run xrandr (install x11-xserver-utils)");
        assert!(status.success(), "xrandr --setmonitor failed");
        VirtualMonitor(name)
    }
}

impl Drop for VirtualMonitor {
    fn drop(&mut self) {
        let _ = std::process::Command::new("xrandr")
            .args(["--delmonitor", self.0])
            .status();
    }
}

#[test]
fn second_monitor_geometry_is_cropped() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    // A 640x480 monitor at a non-zero offset (+640+120) of the 1920x1080
    // test screen. Xvfb needs -noreset to keep it after xrandr exits.
    let _monitor = std::env::var_os("BIXAT_TEST_XVFB")
        .map(|_| VirtualMonitor::add("BIXAT-2", "640/170x480/127+640+120"));
    let displays = get_displays();
    let Some(second) = displays.iter().find(|d| title_size(&d.title) == (640, 480)) else {
        // Only on a real desktop: under linux-test-env.sh the monitor exists.
        assert!(
            std::env::var_os("BIXAT_TEST_XVFB").is_none(),
            "the virtual monitor is missing: {displays:?}"
        );
        println!("SKIPPED: no 640x480 monitor (run under tool/linux-test-env.sh)");
        return;
    };
    assert_ne!(
        second.id, 0,
        "the primary display stays first: {displays:?}"
    );
    let mut c = config("second", AudioMode::None);
    c.display_id = Some(second.id);
    c.max_resolution = None;
    let Some((r, _)) = record_for(c, 1.0) else {
        return;
    };
    assert_eq!((r.width, r.height), (640, 480));
    let p = probe(&r.path);
    assert_eq!((p.width, p.height), (640, 480));
    assert!(p.seconds > 0.5, "file duration {}", p.seconds);
    let _ = std::fs::remove_file(&r.path);
}

/// Runs `xdotool` with `args`.
fn xdotool(args: &[&str]) {
    let status = std::process::Command::new("xdotool")
        .args(args)
        .status()
        .expect("run xdotool");
    assert!(status.success(), "xdotool {args:?} failed");
}

/// The number after `"key":` in a cursor track line.
fn field(line: &str, key: &str) -> Option<f64> {
    let start = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &line[start..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// An active pointer grab by another X client, released on drop.
struct PointerGrab(x11rb::rust_connection::RustConnection);

impl PointerGrab {
    fn take() -> Self {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, EventMask, GrabMode, GrabStatus};
        let (conn, screen) = x11rb::connect(None).expect("connect to X");
        let root = conn.setup().roots[screen].root;
        let reply = conn
            .grab_pointer(
                false,
                root,
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(reply.status, GrabStatus::SUCCESS, "grab the pointer");
        PointerGrab(conn)
    }
}

impl Drop for PointerGrab {
    fn drop(&mut self) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let _ = self.0.ungrab_pointer(x11rb::CURRENT_TIME);
        let _ = self.0.flush();
    }
}

#[test]
fn clicks_and_moves_are_logged_x11() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    // Moves the real pointer: only on the test X server, with xdotool.
    if std::env::var_os("BIXAT_TEST_XVFB").is_none()
        || std::process::Command::new("xdotool")
            .arg("version")
            .output()
            .is_err()
    {
        println!("SKIPPED: needs xdotool under tool/linux-test-env.sh");
        return;
    }
    // A 640x480 monitor at +640+120: positions are relative to it.
    let _monitor = VirtualMonitor::add("BIXAT-C", "640/170x480/127+640+120");
    let displays = get_displays();
    let monitor = displays
        .iter()
        .find(|d| title_size(&d.title) == (640, 480))
        .unwrap_or_else(|| panic!("the virtual monitor is missing: {displays:?}"));
    let mut c = config("cursor", AudioMode::None);
    let track = format!("{}.cursor.ndjson", c.output_path);
    c.display_id = Some(monitor.id);
    c.show_cursor = false;
    c.cursor_track_path = Some(track.clone());

    xdotool(&["mousemove", "0", "0"]);
    let started_at = host_time_now();
    start_recording(c).expect("start_recording");
    std::thread::sleep(Duration::from_millis(300));
    xdotool(&["mousemove", "960", "360"]); // the monitor's middle
    std::thread::sleep(Duration::from_millis(300));
    xdotool(&["click", "1"]);
    std::thread::sleep(Duration::from_millis(100));
    xdotool(&["click", "3"]);
    xdotool(&["click", "4"]); // the wheel: not a click
                              // Another client grabs the pointer (as a window manager, a menu or a
                              // drag does): XInput 2.1+ still delivers the raw click.
    {
        let _grab = PointerGrab::take();
        xdotool(&["click", "2"]);
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    xdotool(&["mousemove", "640", "120"]); // its top-left corner
    std::thread::sleep(Duration::from_millis(300));
    let r = stop_recording().expect("stop_recording");
    assert!(!r.cursor_embedded, "show_cursor is false");

    let text = std::fs::read_to_string(&track).expect("cursor track");
    let lines: Vec<&str> = text.lines().collect();
    let samples: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.contains("\"k\":"))
        .collect();
    // ~1.3 s at 120 Hz.
    assert!(samples.len() >= 100, "{} samples:\n{text}", samples.len());
    let at = |x: f64, y: f64| {
        samples
            .iter()
            .any(|l| field(l, "x") == Some(x) && field(l, "y") == Some(y))
    };
    assert!(at(-1.0, -0.25), "no sample at the root origin:\n{text}");
    assert!(at(0.5, 0.5), "no sample in the middle:\n{text}");
    assert!(at(0.0, 0.0), "no sample at the corner:\n{text}");
    let clicks: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.contains("\"b\":"))
        .collect();
    assert_eq!(
        clicks
            .iter()
            .map(|l| l.rsplit(':').next().unwrap())
            .collect::<Vec<_>>(),
        ["0}", "1}", "2}"],
        "{text}"
    );
    for click in &clicks {
        assert!(click.contains(r#""x":0.500000,"y":0.500000"#), "{click}");
    }
    // t is relative to the first frame, and in order.
    let first = r.first_frame_host_time.expect("first_frame_host_time");
    assert!(first >= started_at);
    let mut last_t = -1.0;
    for line in &lines {
        let t = field(line, "t").unwrap_or_else(|| panic!("no t in {line}"));
        assert!(t >= 0.0 && t >= last_t - 0.01, "{line}");
        last_t = f64::max(last_t, t);
    }
    assert!(field(lines[0], "t").unwrap() < 0.1, "{}", lines[0]);
    let end = r.duration_ms as f64 / 1000.0;
    assert!(last_t <= end + 0.2, "last t {last_t}, video {end} s");
    let _ = std::fs::remove_file(&r.path);
    let _ = std::fs::remove_file(&track);
}

#[test]
fn short_recording_under_one_second_is_valid() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some((r, _)) = record_for(config("short", AudioMode::None), 0.3) else {
        return;
    };
    assert!(r.duration_ms > 0);
    let p = probe(&r.path);
    assert!(p.seconds > 0.0, "file duration {}", p.seconds);
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn mic_with_silence_has_audio_track() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    if !supported_audio().contains(&AudioMode::Mic) {
        println!("SKIPPED: no PulseAudio server");
        return;
    }
    let Some((r, _)) = record_for(config("mic", AudioMode::Mic), 1.5) else {
        return;
    };
    assert!(r.has_audio);
    let p = probe(&r.path);
    assert_eq!(p.audio_streams, 1, "audio streams in {}", r.path);
    // Audio from before the first frame is dropped: it doesn't lengthen
    // the file.
    assert!(
        (1.2..=2.0).contains(&p.seconds),
        "file duration {}",
        p.seconds
    );
    let seconds = r.duration_ms as f64 / 1000.0;
    assert!(
        (p.seconds - seconds).abs() < 0.3,
        "file {} vs {seconds}",
        p.seconds
    );
    let _ = std::fs::remove_file(&r.path);
}

#[test]
fn system_and_mic_mix_into_one_track() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    if !supported_audio().contains(&AudioMode::Both) {
        println!("SKIPPED: no PulseAudio server");
        return;
    }
    let Some((r, _)) = record_for(config("both", AudioMode::Both), 1.0) else {
        return;
    };
    assert!(r.has_audio);
    assert_eq!(probe(&r.path).audio_streams, 1);
    let _ = std::fs::remove_file(&r.path);
}

/// Runs in a child process (GStreamer's registry is per process): drops
/// every H.264 encoder from the registry, then starts a recording.
fn start_without_h264_encoders() {
    gst::init().unwrap();
    let registry = gst::Registry::get();
    for name in ["vah264enc", "vaapih264enc", "x264enc", "openh264enc"] {
        if let Some(feature) = registry.lookup_feature(name) {
            registry.remove_feature(&feature);
        }
    }
    let c = config("noenc", AudioMode::None);
    let path = c.output_path.clone();
    let e = start_recording(c).expect_err("start must fail without an encoder");
    let message = e.to_string();
    assert!(message.starts_with("encoder_missing:"), "{message}");
    assert!(message.contains("gstreamer1.0-plugins-ugly"), "{message}");
    assert!(!std::path::Path::new(&path).exists());
    println!("CHILD OK: {message}");
}

#[test]
fn missing_encoder_reports_encoder_missing() {
    if std::env::var_os(NO_H264_ENV).is_some() {
        start_without_h264_encoders();
        return;
    }
    if !supported() {
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "missing_encoder_reports_encoder_missing",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(NO_H264_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("CHILD OK"),
        "child failed:\n{stdout}\n{stderr}"
    );
}

#[test]
fn start_twice_is_already_recording() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    start_recording(config("twice", AudioMode::None)).expect("first start");
    let second = start_recording(config("twice2", AudioMode::None));
    let r = stop_recording().expect("stop");
    let e = second.expect_err("second start must fail");
    assert!(e.to_string().starts_with("already_recording:"), "{e}");
    let _ = std::fs::remove_file(r.path);
}

#[test]
fn stop_when_idle_is_not_recording() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let e = stop_recording().expect_err("nothing is recording");
    assert!(e.to_string().starts_with("not_recording:"), "{e}");
}

#[test]
fn bad_display_id_fails() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if !supported() {
        return;
    }
    let mut c = config("baddisplay", AudioMode::None);
    c.display_id = Some(99);
    let e = start_recording(c).expect_err("no display 99");
    assert!(e.to_string().starts_with("failed:"), "{e}");
}

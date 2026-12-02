# bixat_screen_recorder

Screen recording for Flutter on **macOS, Windows, Linux, Android, iOS and web**,
with one Dart API. Output is an MP4 (H.264) file. Some browsers can only
produce WebM.

| Platform | Capture backend                          | Encoder                         | Output |
|----------|------------------------------------------|---------------------------------|--------|
| macOS    | ScreenCaptureKit                         | AVAssetWriter (hardware H.264 + AAC) | MP4 file |
| Windows  | Windows.Graphics.Capture (Rust [`scap`]) | OpenH264 → MP4 (Rust)           | MP4 file |
| Linux    | PipeWire / xdg-desktop-portal (`scap`)   | OpenH264 → MP4 (Rust)           | MP4 file |
| Android  | MediaProjection (foreground service)     | MediaCodec + MediaMuxer (hardware H.264 + AAC) | MP4 file |
| iOS      | ReplayKit in-app capture                 | AVAssetWriter (hardware H.264)  | MP4 file |
| Web      | `getDisplayMedia`                        | `MediaRecorder`                 | Blob URL + bytes (MP4 or WebM) |

Frames never pass through Dart: native code (Swift, Kotlin, or Rust on
Windows/Linux) captures and encodes them, and Dart only starts the
recording, stops it, and gets the file path back.

[`scap`]: https://github.com/helmerapp/scap

## Usage

```dart
import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';

if (await BixatScreenRecorder.isSupported()) {
  await BixatScreenRecorder.start(const RecordingOptions(
    fps: 30,
    maxResolution: 1080, // shorter side, i.e. 1080p
    audio: AudioSource.both, // must be in supportedAudioSources()
  ));

  // ...

  final video = await BixatScreenRecorder.stop();
  print(video.path ?? video.url); // file path, or blob: URL on web
  print(video.hasAudio);
}

// Only offer the audio choices this platform can record:
final sources = await BixatScreenRecorder.supportedAudioSources();
```

`start` throws a `ScreenRecorderException` with one of these `code` values:
`unsupported`, `permission_denied`, `already_recording`, `cancelled` (the user
closed the system picker), or `failed`.

### Options

| Option          | Default | Notes |
|-----------------|---------|-------|
| `fps`           | 30      | 1–120. Desktop only produces frames when the screen changes. |
| `maxResolution` | 1080    | Caps the shorter side. `null` keeps the native size. Not used on web. |
| `bitrateKbps`   | auto    | About 0.1 bits per pixel per frame. |
| `showCursor`    | true    | Desktop and web. |
| `audio`         | `none`  | `none` / `microphone` / `system` / `both`. See [Audio](#audio). |
| `displayId`     | main    | Desktop only. Use `BixatScreenRecorder.getDisplays()`. |
| `outputPath`    | temp    | Not used on web. |

## Platform setup

### macOS (12.3+)
* Set the app's deployment target to **12.3** (ScreenCaptureKit needs it).
  System audio needs macOS **13** at runtime.
* Add `NSScreenCaptureUsageDescription` to `Info.plist`. For the microphone,
  also add `NSMicrophoneUsageDescription`, and in a sandboxed app the
  `com.apple.security.device.audio-input` entitlement.
* The user grants **Screen Recording** in System Settings › Privacy & Security.
  macOS usually requires an **app restart** after granting it.
  `requestPermission()` opens the prompt but does not wait for the answer.
* No Rust toolchain is needed on macOS.

### Windows (10 1903+)
* Building needs a Rust toolchain and the MSVC build tools.

### Linux
* Needs PipeWire and xdg-desktop-portal at runtime. This works on Wayland and
  on most current X11 desktops. Each recording shows the portal's
  source-picker dialog.
* Building needs `libpipewire-0.3-dev`, `libdbus-1-dev`, `clang`/`libclang`
  and `pkg-config`.

### Android (API 24+)
Nothing is needed for video. The plugin declares the foreground service and
`FOREGROUND_SERVICE_MEDIA_PROJECTION` itself.
For any audio (`microphone`, `system` or `both`), add this to your app
manifest. Android requires it for system audio too:
```xml
<uses-permission android:name="android.permission.RECORD_AUDIO" />
```
Google Play makes you declare the `mediaProjection` foreground service type
(and `microphone`, if you record the mic) in the Play Console.

### iOS (13+)
For `AudioSource.microphone` or `both`, add `NSMicrophoneUsageDescription`
to `Info.plist`.

### Web
Works only on a **secure context** (HTTPS or localhost) in a **desktop**
browser: Chrome/Edge, Firefox, or **Safari 14.1+**. Call
`BixatScreenRecorder.start()` straight from a button's `onPressed`, without
awaiting anything first. Safari only opens the screen picker during the
user's click. `stop()` returns `video.url` (a `blob:` URL) and `video.bytes`. Call
`BixatScreenRecorder.disposeVideo(video)` to free the blob URL.

## Limitations

**General**
* Only one recording runs at a time.
* Android, iOS and web show a system consent UI **every time** a recording
  starts. This is an OS rule and can't be bypassed.

**macOS**
* Frames only arrive when the screen changes. The last frame is held until
  the moment you call `stop()`, so the duration is correct.
* If a display is disconnected mid-recording, capture stops but `stop()`
  still returns a playable file with what was captured.

**Windows / Linux (Rust)**
* **No audio yet.** Video only.
* Encoding is software-only (OpenH264, Constrained Baseline). 1080p30 is
  fine on modern CPUs. 4K60 at native size will drop frames, which is why
  `maxResolution` defaults to 1080.
* When the encoder falls behind, frames are dropped rather than buffered, so
  memory use stays flat.
* Windows Graphics Capture and PipeWire only deliver a frame when the screen
  changes. The MP4 uses real timestamps, so playback speed is correct, but
  the frame rate varies.
* After `stop()` the file is finished right away. The OS capture session
  closes when the next frame arrives, which is usually within milliseconds.
* OpenH264 is BSD-licensed when built from source, as it is here. Cisco's
  patent coverage applies only to its prebuilt binaries. Check the H.264
  patent situation for your distribution.

**Android**
* Records the whole screen (Android 14+ can let the user pick a single app).
* System audio only includes apps that allow capture. Media and games do by
  default. Calls, notifications and apps that opt out
  (`android:allowAudioPlaybackCapture="false"`, or audio flagged as private)
  are silent. This is Android policy.
* If the device's encoder can't handle the full panel size, the video is
  scaled down until it can.
* Some content (DRM video, `FLAG_SECURE` windows) records as black.
* The user can stop sharing from the status bar. The file is still finalized,
  and the next `stop()` returns it.

**iOS**
* **In-app only.** ReplayKit `startCapture` records only your app's
  screen. Recording the whole system needs a Broadcast Upload Extension, a
  separate target that has to live in the host app, so a plugin can't ship it.
* The video keeps the device orientation of the first frame. Rotating
  mid-recording letterboxes the video.
* Not available in the iOS Simulator for some Xcode versions.

**Web**
* Mobile browsers don't support `getDisplayMedia`.
* The format depends on the browser: Chrome 126+ and Safari produce MP4,
  Firefox produces WebM.
* Safari and Firefox can't share tab/system audio (WebKit/Gecko never
  return audio from `getDisplayMedia`). `system` there records only your
  page's own audio; see [Recording your web app's audio](#recording-your-web-apps-audio).
  On Safari the user picks a window or screen; there are no tabs.
* The user chooses what to share (tab, window or screen) and the
  resolution, so `displayId`, `maxResolution` and `outputPath` are ignored.

### Audio
`start()` throws `unsupported` if you ask for a source the platform can't
record. Use `BixatScreenRecorder.supportedAudioSources()` to build your UI.

| Platform | `microphone` | `system` | `both` |
|----------|:---:|:---:|:---:|
| Android  | ✅ | ✅ Android 10+ (media, games and other apps that allow capture) | ✅ mixed, Android 10+ |
| iOS      | ✅ | ✅ your app's audio only | ✅ mixed |
| Web      | ✅ | Your page's own audio in **every browser** (see below); plus shared tab/system audio on Chromium | ✅ mixed |
| macOS    | ✅ | ✅ everything the system plays (macOS 13+) | ✅ mixed (macOS 13+) |
| Windows / Linux | ❌ (planned) | ❌ (planned) | ❌ |

How `both` is mixed:
* **Android**: the mic and AudioPlaybackCapture are read in 23 ms chunks,
  added together sample by sample, and encoded as one AAC track.
* **Web**: the two audio tracks are mixed live with Web Audio
  (`AudioContext`), because `MediaRecorder` records only one audio track.
* **iOS and macOS**: system and mic audio arrive as separate streams in
  different formats. Each is written to its own track, and on `stop()` they're
  mixed into one AAC track. Video is copied as-is, so this adds well under a
  second per minute of recording.

### Recording your web app's audio
`AudioSource.system` on web also records audio **your page plays**, in
every browser including Safari. Attach the sources once:

```dart
import 'package:web/web.dart' as web;

// An <audio>/<video> element (same-origin, blob:, data:, or with crossOrigin set)
BixatScreenRecorder.attachWebAudio(audioElement);
// ...or every <audio>/<video> currently in the page
BixatScreenRecorder.attachWebPageMedia();
// ...or audio from your own Web Audio graph
final out = myAudioContext.createMediaStreamDestination();
myNode.connect(out);
BixatScreenRecorder.attachWebAudio(out.stream);
```

* Attached elements keep playing for the user, now routed through the
  plugin's `AudioContext`. This can't be undone; `detachWebAudio` only stops
  recording them.
* Cross-origin media without CORS is refused (returns `false`), because Web
  Audio would make it silent.
* Attach after the user has clicked/typed on the page, or the sound pauses
  until their next interaction (browser autoplay rules).
* These calls are no-ops on other platforms, so you don't need `kIsWeb`
  checks.

`RecordedVideo.hasAudio` reports whether audio was actually captured. On
web the user can leave "share audio" unticked, so check it rather than
assuming.

## Development

CI (`.github/workflows/ci.yml`) runs the analyzer and Dart tests, a real
Chrome test that records page audio and checks the tones in the file, the
Rust tests on Linux and Windows, and builds the example for Linux, Windows,
macOS, iOS, Android and web.

```sh
# Regenerate Dart <-> Rust bindings after changing rust/src/api/*.rs
flutter_rust_bridge_codegen generate

# Dart unit tests
flutter test
# Browser test: records page audio in Chrome (auto-accepts the screen picker)
CHROME_EXECUTABLE=$PWD/tool/chrome_for_tests.sh flutter test --platform chrome test/web_page_audio_test.dart

# Rust (Windows/Linux backend) unit tests: synthetic frames -> MP4
cd rust && cargo test --release
# Live 3s capture of your screen (needs screen-recording permission)
cd rust && cargo test --release -- --ignored --nocapture

# The macOS recorder core has no Flutter dependency, so you can build it with
# swiftc plus a small main.swift that calls MacScreenRecorder.start/stop:
#   swiftc macos/bixat_screen_recorder/Sources/bixat_screen_recorder/{MacScreenRecorder,AudioMixer}.swift main.swift

# Example app
cd example && flutter run -d macos   # or windows / linux / chrome / <device>
```

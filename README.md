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
| `onlyThisApp`   | false   | **macOS only.** Record only this app's windows and sound. See [Recording only your app (macOS)](#recording-only-your-app-macos). |
| `onWebChunk`    | null    | **Web only.** Receives the recording in pieces while it records. See [Streaming the recording (web)](#streaming-the-recording-web). |
| `keepWebChunks` | true    | **Web only.** `false` keeps nothing in the tab; `stop()` then returns no `bytes`/`url`. |
| `webChunkInterval` | 1 s  | **Web only.** `MediaRecorder` timeslice. Chrome's MP4 recorder ignores it (see below). |
| `webDisplayAudio` | true   | **Web only.** `false` doesn't ask the browser to share tab/system audio (Chromium); audio attached with `attachWebAudio` still records under `system`/`both`. |
| `onWebEnded` | null    | **Web only.** Called when the browser ends the capture itself (its own "Stop sharing", or the shared window closed). Call `stop()` then to finish. Not called when the app stops. |

Options marked as one platform only are ignored everywhere else.

### Streaming the recording (web)
For long recordings, or to upload while recording (for example S3 multipart
to Cloudflare R2), take the video in pieces instead of one blob at the end:

```dart
await BixatScreenRecorder.start(RecordingOptions(
  audio: AudioSource.both,
  keepWebChunks: false,              // nothing kept in the tab
  onWebChunk: (bytes) => uploader.add(bytes),
));
// Known right after start(), before the first chunk:
final ext = BixatScreenRecorder.webMimeType == 'video/webm' ? 'webm' : 'mp4';
// ...
final video = await BixatScreenRecorder.stop(); // the last chunk has been delivered
await uploader.complete();
```

* Chunks arrive **in order**. Joining them all gives the complete, playable
  file; the first chunk holds the file header.
* `stop()` completes only after the **last** chunk went through `onWebChunk`.
* Errors thrown by `onWebChunk` go to the zone's error handler; the
  recording continues and later chunks still arrive.
* Chunk sizes vary and are often under 5 MiB, the S3 minimum for multipart
  parts other than the last. Buffer them into parts yourself.
* **Chrome's MP4 recorder ignores the timeslice:** it delivers a chunk about
  every **5 s**, plus the rest at `stop()`. Measured on Chrome 158: chunks at
  5.1 s (only the 753-byte header), 10.2 s and 12.0 s for a 12 s recording
  with a 1 s interval. WebM (Firefox) follows the interval.
* With `keepWebChunks: false`, memory stays flat: nothing is held after
  `onWebChunk` returns.

### Recording only your app (macOS)
`onlyThisApp: true` records only your app's windows and your app's sound:

* Other apps' windows don't appear, even when they cover yours; the rest
  of the display is black. Notifications and the menu bar are left out.
* If your app has no window on `displayId`, the display holding its
  largest window is recorded instead.
* With `system`/`both`, "system" means **your app's audio output only**.
  Other apps' sounds aren't recorded.
* **Call audio played through voice-processing I/O** (the
  `VoiceProcessingIO` audio unit that WebRTC and Agora use for echo
  cancellation) **is captured.** Tested by playing a tone through
  `VoiceProcessingIO` with the mic open and echo cancellation on: the tone
  is in the file and another app's sound isn't. This was tested with the
  audio unit directly, not with the WebRTC or Agora SDKs themselves. Check
  your own call setup once.
* If the window was only just shown, `start()` retries for about a second
  until macOS lists it as shareable.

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
* **Crash safety:** while recording, `outputPath` holds a fragmented
  QuickTime movie (a fragment every 10 s). If the app crashes or is killed,
  the file still plays up to the last fragment (at most 10 s lost). It
  contains separate mic and system audio tracks if both were recorded.
  `stop()` converts it in place into a regular MP4 with the index at the
  front. This is a fast copy without re-encoding, but it reads and writes
  the whole file once, so `stop()` on a long recording takes a few seconds
  and briefly needs twice the disk space.
* The recording can't be started while the screen is locked or asleep:
  macOS then lists no displays.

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
* Crash safety works as on macOS: a fragmented QuickTime movie while
  recording, converted to MP4 by `stop()`.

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
* Without `onWebChunk`/`keepWebChunks: false`, the whole recording stays in
  the tab's memory until `stop()` (about 1.3 GB for 2 hours). Use
  [streaming](#streaming-the-recording-web) for long recordings.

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
# Browser tests: page audio and chunk streaming in Chrome (auto-accepts the screen picker)
CHROME_EXECUTABLE=$PWD/tool/chrome_for_tests.sh flutter test --platform chrome test/web_page_audio_test.dart test/web_chunks_test.dart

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

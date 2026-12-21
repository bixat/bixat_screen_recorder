# bixat_screen_recorder

Screen recording for Flutter on **Android, iOS, macOS, Windows, Linux and web**, with one
Dart API, microphone and system audio. Output is an MP4 (H.264) file. Some browsers can only
produce WebM.

| Platform | Capture backend                          | Encoder                         | Output |
|----------|------------------------------------------|---------------------------------|--------|
| macOS    | ScreenCaptureKit                         | AVAssetWriter (hardware H.264 + AAC) | MP4 file |
| Android  | MediaProjection (foreground service)     | MediaCodec + MediaMuxer (hardware H.264 + AAC) | MP4 file |
| iOS      | ReplayKit in-app capture                 | AVAssetWriter (hardware H.264)  | MP4 file |
| Windows  | Windows.Graphics.Capture (10 version 2004+) | Media Foundation (H.264 + AAC) | MP4 file |
| Linux (X11) | `ximagesrc` (GStreamer)               | GStreamer (`x264enc`, or VA-API when present, + AAC) | MP4 file |
| Linux (Wayland) | ScreenCast portal + PipeWire        | GStreamer (as X11)              | MP4 file |
| Web      | `getDisplayMedia`                        | `MediaRecorder`                 | Blob URL + bytes (MP4 or WebM) |

Frames never pass through Dart: native code (Swift, Kotlin or Rust)
captures and encodes them, and Dart only starts the recording, stops it, and
gets the file path back. On Windows and Linux that native code is a Rust
crate built by cargokit during `flutter build`, so a Rust toolchain
(`rustup`) is needed there. Linux is officially **Ubuntu 22.04+ / Debian 12+**.

## Install

```sh
flutter pub add bixat_screen_recorder
```

or in `pubspec.yaml`:

```yaml
dependencies:
  bixat_screen_recorder: ^0.5.0
```

Then follow [Platform setup](#platform-setup) for each platform you ship.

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
  await BixatScreenRecorder.pause(); // nothing is recorded meanwhile
  await BixatScreenRecorder.resume(); // the video goes on without a gap

  final video = await BixatScreenRecorder.stop();
  print(video.path ?? video.url); // file path, or blob: URL on web
  print(video.hasAudio);
}

// Only offer the audio choices this platform can record:
final sources = await BixatScreenRecorder.supportedAudioSources();
```

`start`, `stop`, `pause` and `resume` throw a `ScreenRecorderException` with
one of these `code` values: `unsupported`, `permission_denied`,
`already_recording`, `not_recording` (`stop()`, `pause()` or `resume()`
without a recording), `cancelled` (the user closed
the system picker), `encoder_missing` (Linux: a GStreamer plugin isn't
installed; the message names the package), or `failed`.

On Windows and Linux, `BixatScreenRecorder.onCaptureEnded` emits a reason when
the OS ends the capture by itself (Wayland's "Stop sharing", a display
unplugged). The recording is already finalized; call `stop()` as usual to get
it.

### Pause and resume

`pause()` stops adding to the recording and `resume()` continues it, on every
platform. The video has no gap: the paused time is left out of the file, of
`RecordedVideo.duration` and of the cursor track, and audio and video stay in
sync. The capture itself keeps running, so resuming shows no new consent
dialog (Android, iOS, web, Wayland) and is instant.

* `isPaused` tells whether the recording is paused; `isRecording` stays true
  while paused.
* Pausing when paused, or resuming when not paused, does nothing.
* `stop()` works while paused: the video ends where the pause began.
* Web: `MediaRecorder.pause()`; no chunks reach `onWebChunk` while paused.
* Android: the video encoder is suspended while paused and restarts with a
  key frame.

### Options

| Option          | Default | Notes |
|-----------------|---------|-------|
| `fps`           | 30      | 1–120. Desktop only produces frames when the screen changes. |
| `maxResolution` | 1080    | Caps the shorter side. `null` keeps the native size. Not used on web. |
| `bitrateKbps`   | auto    | About 0.1 bits per pixel per frame. |
| `showCursor`    | true    | Desktop and web. When true on desktop the cursor is drawn into the video (`RecordedVideo.cursorEmbedded`). |
| `audio`         | `none`  | `none` / `microphone` / `system` / `both`. See [Audio](#audio). |
| `displayId`     | main    | Desktop only. Use `BixatScreenRecorder.getDisplays()`. |
| `outputPath`    | temp    | Not used on web. |
| `excludeThisApp` | false | **macOS and Windows.** Exclude this app's windows (e.g. a countdown or stop overlay) from the recording. With ScreenCaptureKit on macOS 13+ this also excludes this app's audio. Ignored when `onlyThisApp` is true, and **ignored on Linux** (X11 can't leave a window out: hide it). |
| `cursorTrackPath` | null  | **Desktop** (macOS, Windows, Linux). Writes the cursor and clicks to this file while recording. See [Cursor track](#cursor-track-desktop). |
| `captureKeys` | false | **Desktop** (needs `cursorTrackPath`). Also writes keyboard shortcuts to the cursor track. See [Keyboard shortcuts](#keyboard-shortcuts-desktop). |
| `onlyThisApp`   | false   | **macOS only.** Record only this app's windows and sound. See [Recording only your app (macOS)](#recording-only-your-app-macos). |
| `onWebChunk`    | null    | **Web only.** Receives the recording in pieces while it records. See [Streaming the recording (web)](#streaming-the-recording-web). |
| `keepWebChunks` | true    | **Web only.** `false` keeps nothing in the tab; `stop()` then returns no `bytes`/`url`. |
| `webChunkInterval` | 1 s  | **Web only.** `MediaRecorder` timeslice. Chrome's MP4 recorder ignores it (see below). |
| `webDisplayAudio` | true   | **Web only.** `false` doesn't ask the browser to share tab/system audio (Chromium); audio attached with `attachWebAudio` still records under `system`/`both`. |
| `onWebEnded` | null    | **Web only.** Called when the browser ends the capture itself (its own "Stop sharing", or the shared window closed). Call `stop()` then to finish. Not called when the app stops. |

Options marked as one platform only are ignored everywhere else.

`RecordedVideo` also carries `firstFrameHostTime` (desktop: the host-clock time
of video t = 0, see [below](#lining-up-your-own-events)) and `cursorEmbedded`
(desktop: the cursor is drawn into the video).

### Cursor track (desktop)
With `cursorTrackPath` set, the recorder writes the pointer to that file while
recording, as newline-delimited JSON (one object per line), for editors that
zoom to the cursor.

```
{"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}
{"t":0.350000,"x":0.512000,"y":0.260000,"b":0}
```

* **Samples** `{"t","x","y","k"}`, 120 per second.
* **Clicks** `{"t","x","y","b"}`; `b` is 0 left, 1 right, 2 middle. Not
  available on Wayland.
* `x` and `y` are normalized to the recorded display with the origin at the
  top left (they can fall outside 0 to 1 if the pointer is on another
  display).
* `t` is seconds since the video's first frame; earlier events are dropped.
  It is video time: events during a pause are dropped, and the time paused
  is not counted.
  `t`, `x` and `y` are written with exactly 6 decimals.
* `k` is the cursor shape: `arrow`, `pointingHand`, `iBeam`, `crosshair`,
  `resizeLeftRight`, `resizeUpDown` or `closedHand`.
* With `showCursor: true`, or on Wayland when the compositor sends no
  separate cursor, the cursor is filmed into the video
  (`RecordedVideo.cursorEmbedded` is true) and the file has no samples.

### Keyboard shortcuts (desktop)
With `captureKeys: true` (and a `cursorTrackPath`) the track also gets lines
like

```
{"t":1.000000,"key":"K","mods":["cmd","shift"]}
```

`mods` are ordered `ctrl, alt, shift, cmd` (`cmd` is Command on macOS and
Win/Super elsewhere). `key` is `A`-`Z`, `0`-`9`, `Esc`, `Enter`, `Tab`,
`Space`, `Backspace`, `Delete`, `Up`, `Down`, `Left`, `Right`, `F1`-`F24`, or
the unshifted character of a punctuation key.

**Privacy rule.** A press is written only if Ctrl, Alt or Cmd/Win is held, or
the key is Esc or F1-F24. Typed characters, Shift-only characters and Enter,
Tab, arrows and Backspace on their own are never written, so a password
typed anywhere is not recorded and its length is not revealed. The filter
runs in the OS keyboard hook, before a press is queued or written. Time spent
paused is left out like the rest of the track. On Windows, Ctrl+Alt without
Win is treated as AltGr and dropped. On macOS, Option is the AltGr
equivalent (`@ € [ ] { } | \ ~` on German/French/Nordic layouts), so Option
(or Option+Shift) without Cmd or Ctrl is dropped unless the key is Esc, F1-F24
or a non-printing key such as Tab or an arrow.

* **macOS** needs the **Input Monitoring** permission (System Settings,
  Privacy & Security). Check it with
  `BixatScreenRecorder.hasInputMonitoringPermission()` and ask with
  `requestInputMonitoringPermission()` before recording; without it no keys
  are written (the recording is not affected). The grant may need an app
  restart. Both return true on other platforms.
* **Windows**: a `WH_KEYBOARD_LL` hook. **Linux X11**: XInput2 raw key events.
  Key names come from the first (unshifted) keysym of each key, so with a
  non-Latin primary layout (Arabic, Cyrillic, ...) shortcuts are dropped, not
  recorded under a wrong name. macOS names keys from the current layout's
  base character (Command+C on Dvorak reads `C`), falling back to the US
  layout.
  **Wayland**: not available, the option is ignored.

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

### Windows (10 version 2004+)
Nothing to configure. The recorder uses Windows.Graphics.Capture, Media
Foundation and WASAPI, all built in. A Rust toolchain (`rustup`) and Visual
Studio's C++ workload build the plugin with `flutter build windows`.
Windows asks for no capture permission. System audio is a loopback of the
default output device. `excludeThisApp` hides your windows from the capture.

### Linux (Ubuntu 22.04+ / Debian 12+)
Install the GStreamer 1.20+ runtime (an app's `.deb` should list these in
`Depends`):

```sh
sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav \
  gstreamer1.0-pipewire gstreamer1.0-pulseaudio gstreamer1.0-x
```

To build the app you also need a Rust toolchain and:

```sh
sudo apt install libunwind-dev   # first, on images that ship libunwind-14-dev
sudo apt install pkg-config clang libclang-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libpipewire-0.3-dev libspa-0.2-dev libdbus-1-dev \
  libx11-dev libxrandr-dev libxi-dev libxfixes-dev libxext-dev
```

Audio works with PulseAudio
or PipeWire (through its Pulse server). A missing plugin fails `start()` with
`encoder_missing` and the package name in the message.

* **X11:** records a display with GStreamer. X11 can't leave a window out of
  a screen capture, so `excludeThisApp` is ignored: hide your own overlay
  windows while recording.
* **Wayland:** the system's screen picker (the ScreenCast portal) opens on
  every `start()`; `displayId` is ignored and `cancelled` means the user
  closed it. The cursor comes from the capture stream's metadata, and clicks
  aren't reported, so an editor can only zoom on cursor pauses. If the
  compositor sends no cursor metadata the cursor is filmed into the video
  (`cursorEmbedded`).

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
  If the writer fails or the file can't be finalized, `stop()` throws
  `failed` but leaves the partial recording at `outputPath`; the error
  message names it.
* The recording can't be started while the screen is locked or asleep:
  macOS then lists no displays.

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
| Windows  | ✅ WASAPI capture | ✅ WASAPI loopback of the default output | ✅ mixed |
| Linux    | ✅ PulseAudio / PipeWire | ✅ the default sink's monitor | ✅ mixed |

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

### Lining up your own events
On desktop, `RecordedVideo.firstFrameHostTime` is when the first frame was
captured, in seconds on the host's monotonic clock: `CACurrentMediaTime()` on
macOS, `QueryPerformanceCounter` on Windows, `CLOCK_MONOTONIC` on Linux.
Video time 0 is that moment. If you log your own events (cursor moves,
clicks, key presses) with that clock, subtract it to get their video time;
if you paused, also subtract the time paused before each event (and drop
events from inside a pause), as the recorder does for the video.
It is `null` on mobile and web.

## Apps using this package

| App | What it records |
|-----|-----------------|
| [Almoltaca](https://almoltaca.com) | Events in a virtual space: records what the meeting host sees and hears. |
| [Bixat Studio](https://bixat.dev/products/bixat-studio) | Polished screen recordings with automatic zooms on clicks, a smooth drawn cursor and fast MP4 export (uses `cursorTrackPath` and `excludeThisApp`). |

Using `bixat_screen_recorder` in your app? Open a pull request to add it here.

## Development

CI (`.github/workflows/ci.yml`) runs the analyzer and Dart tests, a real
Chrome test that records page audio and checks the tones in the file, the
Rust tests on Linux (X11 on Xvfb, PipeWire, PulseAudio null sink) and
Windows (live Graphics Capture), and builds the example for Linux, Windows,
macOS, iOS, Android and web.

```sh
# Regenerate Dart <-> Rust bindings after changing rust/src/api/*.rs
flutter_rust_bridge_codegen generate

# Dart unit tests
flutter test
# Browser tests: page audio and chunk streaming in Chrome (auto-accepts the screen picker)
CHROME_EXECUTABLE=$PWD/tool/chrome_for_tests.sh flutter test --platform chrome test/web_page_audio_test.dart test/web_chunks_test.dart

# Rust (Windows/Linux backend) tests, incl. tests/windows_smoke.rs
cd rust && cargo test --release
# Linux: the same on Xvfb + PulseAudio + PipeWire (docker/linux-dev.Dockerfile has everything)
cd rust && ../tool/linux-test-env.sh cargo test --release
# Live 3s capture of your screen (needs screen-recording permission)
cd rust && cargo test --release -- --ignored --nocapture

# The macOS recorder core has no Flutter dependency, so you can build it with
# swiftc plus a small main.swift that calls MacScreenRecorder.start/stop:
#   swiftc macos/bixat_screen_recorder/Sources/bixat_screen_recorder/{MacScreenRecorder,AudioMixer,CursorTracker,PauseTimeline}.swift main.swift

# Example app
cd example && flutter run -d macos   # or windows / linux / chrome / <device>
```

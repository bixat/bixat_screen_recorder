## 0.6.0

* **Keyboard shortcut capture** (desktop): `RecordingOptions.captureKeys`
  (default false, needs `cursorTrackPath`) writes
  `{"t":1.0,"key":"K","mods":["cmd","shift"]}` lines into the cursor track.
  **Privacy:** only presses with Ctrl/Alt/Cmd(Win/Super) held, plus Esc and
  F1-F24, are written; typed characters, Shift-only presses and Enter, Tab,
  arrows and Backspace alone never are. The filter runs in the OS hook,
  before anything is queued. Paused time is left out. macOS: listen-only
  `CGEventTap` (Input Monitoring); Windows: `WH_KEYBOARD_LL` (Ctrl+Alt
  without Win is treated as AltGr and dropped; on macOS, Option without
  Cmd/Ctrl is likewise dropped, except Esc, F-keys and non-printing keys);
  Linux X11: XInput2 raw key
  events; Wayland: ignored.
* `BixatScreenRecorder.hasInputMonitoringPermission()` and
  `requestInputMonitoringPermission()` (macOS Input Monitoring; true on
  other platforms).

## 0.5.0

* **Pause and resume**: `BixatScreenRecorder.pause()`, `resume()` and
  `isPaused`, on every platform. The capture keeps running (no new consent
  dialog on resume); what is captured while paused is dropped and the rest
  moves back, so the file has no gap, audio stays in sync, and
  `RecordedVideo.duration` and the cursor track (`t`) leave the paused time
  out. `stop()` works while paused. Both are no-ops when already in that
  state and throw `not_recording` without a recording.
* The example app has a Pause/Resume button.

## 0.4.1

* Fix: the published 0.4.0 package left out the Windows and Linux backend
  (`rust/`, `cargokit/`, `windows/`, `linux/`), so Windows and Linux apps
  could not build from pub.dev. 0.4.1 ships it. No API changes.

## 0.4.0

* **Windows and Linux are supported.** Windows 10 2004+ records with
  Windows.Graphics.Capture and Media Foundation; Linux records X11 with
  GStreamer and Wayland through the ScreenCast portal and PipeWire (Ubuntu
  22.04+ / Debian 12+). The Rust backend (built by cargokit) handles video,
  microphone and system audio, and `isSupported()` is true there. The Linux
  runtime packages are listed in the README.
* `RecordingOptions.cursorTrackPath` (macOS, Windows, Linux): writes the
  cursor (120 Hz samples with shape) and clicks to a newline-delimited JSON
  file while recording. `RecordedVideo.cursorEmbedded` says when the cursor is
  drawn into the video instead.
* `RecordedVideo.firstFrameHostTime` is now set on all desktop platforms
  (macOS, Windows, Linux), not only macOS.
* `RecordingOptions.excludeThisApp` also works on Windows. It is ignored on
  Linux (X11 can't exclude a window; the Wayland portal has its own picker).
* `BixatScreenRecorder.onCaptureEnded` (Windows, Linux): the OS ended the
  capture (Wayland "Stop sharing", display unplugged).
* New `ScreenRecorderException` code `encoder_missing` (Linux: a GStreamer
  plugin is missing); `not_recording` is documented.
* New runtime dependency `freezed_annotation`, pulled in by the
  flutter_rust_bridge generated bindings (a plain Dart package; no action
  needed in your app).
* The example app builds for Windows and Linux and explains the Wayland
  behavior.

## 0.3.0

* macOS: `RecordingOptions.excludeThisApp` leaves this app's windows (and
  its audio) out of the recording. Ignored when `onlyThisApp` is true.
* macOS: `RecordedVideo.firstFrameHostTime`, the host-clock time (seconds,
  same clock as `CACurrentMediaTime()`) of the video's first frame, i.e. of
  video t = 0. Use it to line up your own timestamped events with the video.
  `null` on other platforms in this release (0.4.0 adds Windows and Linux).
* macOS: when the writer fails or can't finalize, `stop()` no longer deletes
  the partial recording. It stays at `outputPath` (it plays up to the last
  fragment) and the error message names its path.
* Web: `RecordingOptions.webDisplayAudio` (default true). `false` skips the
  browser's tab/system audio share while attached page audio still records.
* Web: `RecordingOptions.onWebEnded` is called when the browser ends the
  capture itself (its own "Stop sharing"), so the app can finish.

## 0.2.0

* Supported platforms for this release: Android, iOS, macOS and web.
  Windows and Linux report `isSupported() == false`; their Rust backend stays
  in the repository until it builds there.
* Web: `RecordingOptions.onWebChunk` delivers the recording in pieces, in
  order, while it records (e.g. to upload as you go). `keepWebChunks: false`
  keeps nothing in the tab; `webChunkInterval` sets the `MediaRecorder`
  timeslice; `BixatScreenRecorder.webMimeType` gives the format before the
  first chunk. `stop()` returns after the last chunk was delivered.
* macOS: `RecordingOptions.onlyThisApp` records only this app's windows and
  audio (including audio played through voice-processing I/O).
* macOS and iOS: crash-safe recording. A fragmented QuickTime movie is
  written while recording (playable up to the last 10 s fragment if the app
  dies) and converted to a regular MP4 with fast start by `stop()`.
* macOS: clearer errors (underlying AVFoundation codes; locked screen or
  missing permission instead of "Display not found").
* Example: "Stream chunks" toggle (web) and "Only this app" toggle (macOS);
  removed a stale framework link that kept the macOS example from launching.

## 0.1.0

* Web: `attachWebAudio` / `attachWebPageMedia` record the page's own audio
  (`<audio>`/`<video>` or a Web Audio `MediaStream`) as part of
  `AudioSource.system` in every browser, including Safari and Firefox.
* Web: `start()` reaches `getDisplayMedia` inside the user's click, so
  Safari's picker opens.
* Android: MediaCodec + MediaMuxer pipeline. Adds system audio
  (AudioPlaybackCapture, Android 10+) and mic + system mixed into one track.
  Falls back to a smaller size when the encoder can't take the panel
  resolution.
* macOS: native ScreenCaptureKit + AVAssetWriter backend (hardware H.264 +
  AAC). Records the microphone, system audio (macOS 13+) or both mixed, and
  no longer needs a Rust toolchain.
* `AudioSource` (`none` / `microphone` / `system` / `both`) replaces
  `recordAudio`. `BixatScreenRecorder.supportedAudioSources()` reports what
  the platform can do, and unsupported choices are rejected.
* Web: mixes microphone and tab/system audio into one track.
* iOS: records app audio, and mixes app + mic audio into one track.
* `RecordedVideo.hasAudio`.
* Screen recording to MP4 on macOS, Windows and Linux (Rust: scap + OpenH264).
* Android (MediaProjection + MediaRecorder), iOS (ReplayKit + AVAssetWriter)
  and web (getDisplayMedia + MediaRecorder) implementations.
* Single `BixatScreenRecorder` API with `RecordingOptions` / `RecordedVideo`.

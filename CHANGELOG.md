## 0.3.0

* macOS: `RecordingOptions.excludeThisApp` leaves this app's windows (and
  its audio) out of the recording. Ignored when `onlyThisApp` is true.

## Unreleased

* macOS: `RecordedVideo.firstFrameHostTime`, the host-clock time (seconds,
  same clock as `CACurrentMediaTime()`) of the video's first frame, i.e. of
  video t = 0. Use it to line up your own timestamped events with the video.
  `null` on other platforms.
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

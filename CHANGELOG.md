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

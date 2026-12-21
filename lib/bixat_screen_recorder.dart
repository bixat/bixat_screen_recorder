/// Cross-platform screen recording for Flutter.
///
/// | Platform | Backend                                   | Output |
/// |----------|-------------------------------------------|--------|
/// | macOS    | ScreenCaptureKit + AVAssetWriter          | MP4    |
/// | Android  | MediaProjection + MediaCodec/MediaMuxer   | MP4    |
/// | iOS      | ReplayKit (in-app) + AVAssetWriter        | MP4    |
/// | Web      | getDisplayMedia + MediaRecorder           | MP4/WebM |
///
/// Windows and Linux aren't supported in this release: [isSupported] returns
/// false and [start] throws `unsupported`.
library;

import 'src/models.dart';
import 'src/platform/create_stub.dart'
    if (dart.library.io) 'src/platform/create_io.dart'
    if (dart.library.js_interop) 'src/platform/recorder_web.dart';
import 'src/platform/recorder_platform.dart';

export 'src/models.dart';

class BixatScreenRecorder {
  BixatScreenRecorder._();

  static final RecorderPlatform _platform = createRecorderPlatform();
  static bool _recording = false;
  static bool _paused = false;

  /// Whether a recording started by this API is running (also while
  /// paused).
  static bool get isRecording => _recording;

  /// Whether the current recording is paused (see [pause]).
  static bool get isPaused => _paused;

  /// **Web only** (null elsewhere): the MIME type of the current or last
  /// recording without codec parameters, e.g. `video/mp4` or `video/webm`.
  /// Set as soon as [start] completes, before the first
  /// [RecordingOptions.onWebChunk] call, so you can name an upload `.mp4`
  /// or `.webm` up front.
  static String? get webMimeType => _platform.webMimeType;

  static Future<bool> isSupported() => _platform.isSupported();

  /// **Windows / Linux**: emits a reason when the OS ends the capture by
  /// itself (Wayland's "Stop sharing", a display unplugged). The recording
  /// has already been finalized; call [stop] as usual to get it. Never emits
  /// on other platforms.
  static Stream<String> get onCaptureEnded => _platform.onCaptureEnded;

  static Future<bool> hasPermission() => _platform.hasPermission();

  /// Desktop: OS screen-recording permission (macOS needs an app restart
  /// after granting). Mobile: microphone. Web: always true; the browser asks
  /// on every [start].
  static Future<bool> requestPermission() => _platform.requestPermission();

  /// macOS: whether the app may listen to keyboard shortcuts (Input
  /// Monitoring), needed for [RecordingOptions.captureKeys]. True on every
  /// other platform.
  static Future<bool> hasInputMonitoringPermission() =>
      _platform.hasInputMonitoringPermission();

  /// macOS: asks for Input Monitoring (system prompt the first time; the
  /// grant may need an app restart). True on every other platform.
  static Future<bool> requestInputMonitoringPermission() =>
      _platform.requestInputMonitoringPermission();

  /// Displays that can be recorded. Only populated on macOS, Windows, Linux.
  static Future<List<RecorderDisplay>> getDisplays() => _platform.getDisplays();

  /// Audio sources this platform can record. Always contains
  /// [AudioSource.none].
  ///
  /// | Platform | Sources |
  /// |----------|---------|
  /// | Android  | none, microphone; plus system and both on Android 10+ |
  /// | iOS      | none, microphone, system (app audio), both |
  /// | Web      | all. `system` = shared tab/system audio (Chromium only) plus the page's own audio from [attachWebAudio] (every browser) |
  /// | macOS    | none, microphone; plus system and both on macOS 13+ |
  /// | Windows / Linux | none (not supported in this release) |
  static Future<Set<AudioSource>> supportedAudioSources() =>
      _platform.supportedAudioSources();

  /// Starts recording. On Android, iOS and web this shows the system consent
  /// UI and completes once the user accepts (or throws `cancelled`).
  ///
  /// On web, call this directly from a click/tap handler without awaiting
  /// anything first: Safari only opens the screen picker during a user
  /// gesture.
  static Future<void> start(
      [RecordingOptions options = const RecordingOptions()]) async {
    if (_recording) {
      throw ScreenRecorderException(
          'already_recording', 'A recording is already in progress');
    }
    if (options.audio != AudioSource.none) {
      // Answer synchronously where possible (web): Safari only opens the
      // screen picker if it is requested during the user's click.
      final supported = _platform.supportedAudioSourcesSync() ??
          await _platform.supportedAudioSources();
      if (!supported.contains(options.audio)) {
        throw ScreenRecorderException('unsupported',
            'Audio source "${options.audio.name}" is not supported on this platform');
      }
    }
    await _platform.start(options);
    _recording = true;
    _paused = false;
  }

  /// Pauses the current recording. Nothing is recorded until [resume], and
  /// the video continues without a gap: the paused time is left out of the
  /// file, of [RecordedVideo.duration] and of the cursor track
  /// ([RecordingOptions.cursorTrackPath]). The capture stays open, so
  /// resuming asks for no new consent.
  ///
  /// Does nothing when already paused. Throws `not_recording` when no
  /// recording is running. [stop] works while paused; the video then ends
  /// where it was paused.
  static Future<void> pause() async {
    if (!_recording) {
      throw ScreenRecorderException(
          'not_recording', 'No recording in progress');
    }
    if (_paused) return;
    await _platform.pause();
    _paused = true;
  }

  /// Resumes a recording paused with [pause]. Does nothing when not paused.
  /// Throws `not_recording` when no recording is running.
  static Future<void> resume() async {
    if (!_recording) {
      throw ScreenRecorderException(
          'not_recording', 'No recording in progress');
    }
    if (!_paused) return;
    await _platform.resume();
    _paused = false;
  }

  /// Stops recording and returns the finished video.
  static Future<RecordedVideo> stop() async {
    try {
      return await _platform.stop();
    } finally {
      _recording = false;
      _paused = false;
    }
  }

  /// **Web only** (returns false elsewhere): records your page's own audio
  /// as part of [AudioSource.system]/[AudioSource.both], in every browser,
  /// including Safari and Firefox, which can't share tab/system audio.
  ///
  /// [source] is a `web.HTMLMediaElement` (`<audio>`/`<video>`) or a
  /// `web.MediaStream` with audio tracks, e.g. from your own Web Audio graph
  /// via `createMediaStreamDestination()`.
  ///
  /// * Attaching is permanent for an element: from then on it plays through
  ///   the plugin's AudioContext (still audible). [detachWebAudio] only stops
  ///   recording it.
  /// * Cross-origin media without CORS is refused (returns false) because it
  ///   would go silent. So are elements with no source yet; attach once
  ///   `src` is set.
  /// * Attach after the user has interacted with the page, or the element's
  ///   sound pauses until their next click/keypress (browser autoplay rules).
  static bool attachWebAudio(Object source) => _platform.attachAudio(source);

  /// Stops recording a source added with [attachWebAudio].
  static void detachWebAudio(Object source) => _platform.detachAudio(source);

  /// **Web only**: [attachWebAudio] for every `<audio>`/`<video>` currently in
  /// the document. Returns how many were attached. Elements created later
  /// (e.g. `new Audio()` that's never added to the page) need
  /// [attachWebAudio].
  static int attachWebPageMedia() => _platform.attachPageMedia();

  /// Releases resources held by [video] (the blob URL on web). No-op elsewhere.
  static Future<void> disposeVideo(RecordedVideo video) =>
      _platform.disposeVideo(video);
}

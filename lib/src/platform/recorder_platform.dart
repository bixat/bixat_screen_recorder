import '../models.dart';

/// Implemented once per platform family:
/// * Windows / Linux (Rust FFI)            -> recorder_desktop.dart
/// * Android / iOS / macOS (MethodChannel) -> recorder_channel.dart
/// * web (MediaRecorder)                   -> recorder_web.dart
abstract class RecorderPlatform {
  Future<bool> isSupported();
  Future<bool> hasPermission();
  Future<bool> requestPermission();

  /// macOS: Input Monitoring, needed to capture keyboard shortcuts. True
  /// everywhere else.
  Future<bool> hasInputMonitoringPermission() async => true;
  Future<bool> requestInputMonitoringPermission() async => true;
  Future<List<RecorderDisplay>> getDisplays();
  Future<Set<AudioSource>> supportedAudioSources();

  /// Same as [supportedAudioSources] when it can be answered without waiting.
  /// The web uses this so `start()` reaches `getDisplayMedia` within the
  /// user's click: Safari refuses to open the picker otherwise.
  Set<AudioSource>? supportedAudioSourcesSync() => null;

  /// Web only: record this page's own audio. No-op (false/0) elsewhere.
  bool attachAudio(Object source) => false;
  void detachAudio(Object source) {}
  int attachPageMedia() => 0;

  /// Web only: MIME type of the current (or last) recording, set when
  /// `start()` completes, before the first chunk.
  String? get webMimeType => null;

  /// Desktop (Windows/Linux): reason strings for captures the OS ended on
  /// its own. Never emits on other platforms.
  Stream<String> get onCaptureEnded => const Stream.empty();

  Future<void> start(RecordingOptions options);
  Future<RecordedVideo> stop();

  /// Stops adding to the recording until [resume]; the capture keeps
  /// running so resuming needs no new consent. Does nothing when paused.
  Future<void> pause();

  /// Continues a paused recording. Does nothing when not paused.
  Future<void> resume();

  Future<void> disposeVideo(RecordedVideo video) async {}
}

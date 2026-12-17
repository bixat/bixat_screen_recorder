import '../models.dart';
import 'recorder_platform.dart';

RecorderPlatform createRecorderPlatform() => _Unsupported();

class _Unsupported extends RecorderPlatform {
  Never _fail() => throw ScreenRecorderException(
      'unsupported', 'Screen recording is not supported on this platform');

  @override
  Future<bool> isSupported() async => false;
  @override
  Future<bool> hasPermission() async => false;
  @override
  Future<bool> requestPermission() async => false;
  @override
  Future<List<RecorderDisplay>> getDisplays() async => const [];
  @override
  Future<Set<AudioSource>> supportedAudioSources() async => const {};
  @override
  Future<void> start(RecordingOptions options) async => _fail();
  @override
  Future<RecordedVideo> stop() async => _fail();
  @override
  Future<void> pause() async => _fail();
  @override
  Future<void> resume() async => _fail();
}

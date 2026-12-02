// Records the real screen. Needs a device/emulator and someone (or a script)
// to accept the system screen-capture dialog for each recording:
//   flutter test integration_test/record_test.dart -d <device>
import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  for (final audio in AudioSource.values) {
    testWidgets('records 4s with audio=${audio.name}', (tester) async {
      final supported = await BixatScreenRecorder.supportedAudioSources();
      if (!supported.contains(audio)) {
        debugPrint('BIXAT_SKIP ${audio.name}');
        return;
      }
      // Something on screen that changes, so the video has motion.
      await tester.pumpWidget(const MaterialApp(home: _Spinner()));

      await BixatScreenRecorder.start(RecordingOptions(audio: audio, maxResolution: 720));
      for (var i = 0; i < 40; i++) {
        await tester.pump(const Duration(milliseconds: 100));
        await Future<void>.delayed(const Duration(milliseconds: 100));
      }
      final video = await BixatScreenRecorder.stop();
      debugPrint('BIXAT_RESULT ${audio.name} ${video.path} '
          '${video.width}x${video.height} ${video.duration.inMilliseconds}ms '
          'audio=${video.hasAudio}');

      expect(video.path, isNotNull);
      expect(video.hasAudio, audio != AudioSource.none);
    });
  }
}

class _Spinner extends StatelessWidget {
  const _Spinner();

  @override
  Widget build(BuildContext context) =>
      const Scaffold(body: Center(child: CircularProgressIndicator()));
}

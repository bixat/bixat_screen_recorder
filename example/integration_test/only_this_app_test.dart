// macOS: records with onlyThisApp. Put another app's window over this one
// while it runs; it must not appear in the file.
//   flutter test integration_test/only_this_app_test.dart -d macos
import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('records only this app', (tester) async {
    await tester.pumpWidget(const MaterialApp(
      home: Scaffold(
        backgroundColor: Color(0xFFFF00FF), // magenta: easy to find in frames
        body: Center(child: CircularProgressIndicator(color: Colors.white)),
      ),
    ));
    await tester.pump(const Duration(milliseconds: 500));
    final audio = (await BixatScreenRecorder.supportedAudioSources())
            .contains(AudioSource.system)
        ? AudioSource.system
        : AudioSource.none;
    await BixatScreenRecorder.start(
        RecordingOptions(onlyThisApp: true, audio: audio, maxResolution: 720));
    for (var i = 0; i < 40; i++) {
      await tester.pump(const Duration(milliseconds: 100));
      await Future<void>.delayed(const Duration(milliseconds: 100));
    }
    final video = await BixatScreenRecorder.stop();
    debugPrint('BIXAT_RESULT onlyThisApp ${video.path} '
        '${video.width}x${video.height} ${video.duration.inMilliseconds}ms '
        'audio=${video.hasAudio}');
    expect(video.path, isNotNull);
  });
}

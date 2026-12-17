// Pauses a real recording. Needs a device/emulator (or desktop) and someone
// (or a script) to accept the system screen-capture dialog:
//   flutter test integration_test/pause_test.dart -d <device>
import 'dart:io';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  Future<void> spin(WidgetTester tester, Duration d) async {
    final until = DateTime.now().add(d);
    while (DateTime.now().isBefore(until)) {
      await tester.pump(const Duration(milliseconds: 50));
      await Future<void>.delayed(const Duration(milliseconds: 50));
    }
  }

  testWidgets('pause leaves the paused time out', (tester) async {
    final desktop = !kIsWeb &&
        (Platform.isMacOS || Platform.isWindows || Platform.isLinux);
    final track = desktop
        ? '${Directory.systemTemp.path}/bixat_pause_cursor.ndjson'
        : null;
    final supported = await BixatScreenRecorder.supportedAudioSources();
    final audio = supported.contains(AudioSource.microphone)
        ? AudioSource.microphone
        : AudioSource.none;
    await tester.pumpWidget(const MaterialApp(home: _Spinner()));

    await expectLater(
      BixatScreenRecorder.pause(),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'not_recording')),
    );

    await BixatScreenRecorder.start(RecordingOptions(
        audio: audio, maxResolution: 720, cursorTrackPath: track));
    await spin(tester, const Duration(milliseconds: 1500));
    await BixatScreenRecorder.pause();
    await BixatScreenRecorder.pause(); // does nothing
    expect(BixatScreenRecorder.isPaused, isTrue);
    expect(BixatScreenRecorder.isRecording, isTrue);
    await spin(tester, const Duration(seconds: 2));
    await BixatScreenRecorder.resume();
    expect(BixatScreenRecorder.isPaused, isFalse);
    await spin(tester, const Duration(milliseconds: 1500));
    final video = await BixatScreenRecorder.stop();
    expect(BixatScreenRecorder.isPaused, isFalse);
    debugPrint('BIXAT_RESULT pause ${video.path} '
        '${video.duration.inMilliseconds}ms audio=${video.hasAudio}');

    // About 3 s: the 2 s pause is not in the video.
    expect(video.duration.inMilliseconds, inInclusiveRange(2500, 3800));
    expect(video.hasAudio, audio != AudioSource.none);

    if (track != null) {
      final times = File(track)
          .readAsLinesSync()
          .where((l) => l.isNotEmpty)
          .map((l) => double.parse(RegExp(r'"t":([0-9.]+)').firstMatch(l)![1]!))
          .toList();
      expect(times, isNotEmpty);
      // The track follows the video's time, pauses left out too.
      expect(times.last, lessThan(video.duration.inMilliseconds / 1000 + 0.3));
      // No jump where the pause was: samples come at 120 Hz.
      for (var i = 1; i < times.length; i++) {
        expect(times[i] - times[i - 1], lessThan(0.5), reason: 'at $i');
      }
    }
  });
}

class _Spinner extends StatelessWidget {
  const _Spinner();

  @override
  Widget build(BuildContext context) =>
      const Scaffold(body: Center(child: CircularProgressIndicator()));
}

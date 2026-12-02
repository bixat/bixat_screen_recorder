import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  test('reports platform support', () async {
    expect(await BixatScreenRecorder.isSupported(), isA<bool>());
  });

  test('stop without start throws not_recording', () async {
    await expectLater(
      BixatScreenRecorder.stop(),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'not_recording')),
    );
  });
}

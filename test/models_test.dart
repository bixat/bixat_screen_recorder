import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  // On a macOS host the recorder talks to the native plugin over this
  // channel; pretend the platform supports no audio.
  TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
      .setMockMethodCallHandler(const MethodChannel('bixat_screen_recorder'),
          (call) async => call.method == 'supportedAudioSources' ? ['none'] : null);

  test('AudioSource helpers', () {
    expect(AudioSource.none.includesMicrophone, isFalse);
    expect(AudioSource.none.includesSystem, isFalse);
    expect(AudioSource.microphone.includesMicrophone, isTrue);
    expect(AudioSource.microphone.includesSystem, isFalse);
    expect(AudioSource.system.includesSystem, isTrue);
    expect(AudioSource.system.includesMicrophone, isFalse);
    expect(AudioSource.both.includesMicrophone, isTrue);
    expect(AudioSource.both.includesSystem, isTrue);
  });

  test('RecordingOptions.toMap sends the audio source by name', () {
    final map = const RecordingOptions(audio: AudioSource.both).toMap();
    expect(map['audio'], 'both');
    expect(map.containsKey('recordAudio'), isFalse);
    expect(map['displayId'], isNull);
  });

  test('unsupported audio source is rejected before recording starts', () async {
    await expectLater(
      BixatScreenRecorder.start(const RecordingOptions(audio: AudioSource.microphone)),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'unsupported')),
    );
    expect(BixatScreenRecorder.isRecording, isFalse);
  });
}

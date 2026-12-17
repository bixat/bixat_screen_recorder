import 'dart:async';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:bixat_screen_recorder/src/platform/recorder_desktop.dart';
import 'package:bixat_screen_recorder/src/rust/api/recorder.dart' as rust;
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart';
import 'package:flutter_test/flutter_test.dart';

/// Stands in for the generated flutter_rust_bridge functions, so these tests
/// run without the native library.
class FakeRustApi implements DesktopRustApi {
  rust.RecordingConfig? started;
  Object? startError;
  rust.RecordingResult? stopResult;
  Object? stopError;
  Object? initError;
  final events = StreamController<rust.CaptureEvent>.broadcast();

  @override
  Future<void> init() async {
    if (initError != null) throw initError!;
  }

  @override
  Future<bool> isSupported() async => true;

  @override
  Future<List<rust.AudioMode>> supportedAudio() async =>
      [rust.AudioMode.none, rust.AudioMode.both];

  @override
  Future<List<rust.DisplayInfo>> getDisplays() async =>
      [const rust.DisplayInfo(id: 1, title: 'Main')];

  @override
  Future<void> startRecording(rust.RecordingConfig config) async {
    if (startError != null) throw startError!;
    started = config;
  }

  @override
  Future<rust.RecordingResult> stopRecording() async {
    if (stopError != null) throw stopError!;
    return stopResult!;
  }

  final calls = <String>[];
  Object? pauseError;

  @override
  Future<void> pauseRecording() async {
    if (pauseError != null) throw pauseError!;
    calls.add('pause');
  }

  @override
  Future<void> resumeRecording() async {
    if (pauseError != null) throw pauseError!;
    calls.add('resume');
  }

  @override
  Stream<rust.CaptureEvent> captureEvents() => events.stream;
}

void main() {
  late FakeRustApi api;
  late DesktopRecorder recorder;

  setUp(() {
    api = FakeRustApi();
    recorder = DesktopRecorder(api: api);
  });

  test('start maps RecordingOptions to RecordingConfig', () async {
    await recorder.start(const RecordingOptions(
      fps: 60,
      maxResolution: 720,
      bitrateKbps: 8000,
      showCursor: false,
      displayId: 2,
      outputPath: '/tmp/out.mp4',
      audio: AudioSource.both,
      excludeThisApp: true,
      cursorTrackPath: 'c.ndjson',
    ));

    final c = api.started!;
    expect(c.audio, rust.AudioMode.both);
    expect(c.excludeThisApp, isTrue);
    expect(c.cursorTrackPath, 'c.ndjson');
    expect(c.outputPath, '/tmp/out.mp4');
    expect(c.fps, 60);
    expect(c.maxResolution, 720);
    expect(c.bitrateKbps, 8000);
    expect(c.showCursor, isFalse);
    expect(c.displayId, 2);
  });

  test('error code prefix becomes ScreenRecorderException.code', () async {
    api.startError =
        AnyhowException('encoder_missing: install gstreamer1.0-plugins-ugly');

    await expectLater(
      recorder.start(const RecordingOptions()),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'encoder_missing')
          .having((e) => e.message, 'message',
              'install gstreamer1.0-plugins-ugly')),
    );
  });

  test('an error without a known code is "failed"', () async {
    api.startError = AnyhowException('something broke');

    await expectLater(
      recorder.start(const RecordingOptions()),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'failed')
          .having((e) => e.message, 'message', 'something broke')),
    );
  });

  test('stop while idle is not_recording', () async {
    api.stopError = AnyhowException('not_recording: no recording in progress');

    await expectLater(
      recorder.stop(),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'not_recording')
          .having((e) => e.message, 'message', 'no recording in progress')),
    );
  });

  test('pause and resume reach Rust', () async {
    await recorder.pause();
    await recorder.resume();
    expect(api.calls, ['pause', 'resume']);
  });

  test('pause while idle is not_recording', () async {
    api.pauseError =
        AnyhowException('not_recording: no recording in progress');

    await expectLater(
      recorder.pause(),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'not_recording')),
    );
  });

  test('a Rust panic becomes a "failed" ScreenRecorderException', () async {
    api.startError = PanicException('index out of bounds');

    await expectLater(
      recorder.start(const RecordingOptions()),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'failed')
          .having((e) => e.message, 'message', contains('index out of bounds'))),
    );
  });

  test('a failed library init becomes a "failed" ScreenRecorderException',
      () async {
    api.initError = StateError('Failed to load dynamic library');

    await expectLater(
      recorder.stop(),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'failed')
          .having((e) => e.message, 'message',
              contains('Failed to load dynamic library'))),
    );
  });

  test('without the native library nothing is supported', () async {
    api.initError = ArgumentError("Failed to load dynamic library "
        "'libbixat_screen_recorder.so'");

    expect(await recorder.isSupported(), isFalse);
    expect(await recorder.supportedAudioSources(), {AudioSource.none});
    expect(await recorder.getDisplays(), isEmpty);
  });

  test('CaptureEvent.ended arrives on onCaptureEnded', () async {
    final reason = recorder.onCaptureEnded.first;
    // Let the recorder subscribe to the Rust stream before it emits.
    await Future<void>.delayed(Duration.zero);
    api.events.add(const rust.CaptureEvent.ended(reason: 'stopped_by_system'));

    expect(await reason, 'stopped_by_system');
  });

  test('stop maps RecordingResult to RecordedVideo', () async {
    api.stopResult = rust.RecordingResult(
      path: '/tmp/out.mp4',
      durationMs: BigInt.from(2500),
      width: 1920,
      height: 1080,
      hasAudio: true,
      firstFrameHostTime: 12.5,
      cursorEmbedded: true,
    );

    final video = await recorder.stop();

    expect(video.path, '/tmp/out.mp4');
    expect(video.mimeType, 'video/mp4');
    expect(video.duration, const Duration(milliseconds: 2500));
    expect(video.width, 1920);
    expect(video.height, 1080);
    expect(video.hasAudio, isTrue);
    expect(video.firstFrameHostTime, 12.5);
    expect(video.cursorEmbedded, isTrue);
  });

  test('supportedAudioSources maps AudioMode to AudioSource', () async {
    expect(await recorder.supportedAudioSources(),
        {AudioSource.none, AudioSource.both});
  });
}

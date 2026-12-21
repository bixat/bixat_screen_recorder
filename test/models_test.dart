import 'dart:io';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final calls = <MethodCall>[];
  Map<String, Object?> stopResult = {
    'path': '/tmp/x.mp4',
    'durationMs': 1000,
    'hasAudio': false,
  };
  // On a macOS host the recorder talks to the native plugin over this
  // channel; pretend the platform supports no audio.
  TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
      .setMockMethodCallHandler(const MethodChannel('bixat_screen_recorder'),
          (call) async {
    calls.add(call);
    return switch (call.method) {
      'supportedAudioSources' => ['none'],
      'start' => null,
      'stop' => stopResult,
      _ => null,
    };
  });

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

  test('webDisplayAudio defaults to true and keeps the given value', () {
    expect(const RecordingOptions().webDisplayAudio, isTrue);
    expect(const RecordingOptions(webDisplayAudio: false).webDisplayAudio,
        isFalse);
  });

  test('onWebEnded defaults to null and keeps the given callback', () {
    expect(const RecordingOptions().onWebEnded, isNull);
    var called = 0;
    final o = RecordingOptions(onWebEnded: () => called++);
    o.onWebEnded!();
    expect(called, 1);
  });

  test('RecordingOptions.toMap sends the audio source by name', () {
    final map = const RecordingOptions(audio: AudioSource.both).toMap();
    expect(map['audio'], 'both');
    expect(map.containsKey('recordAudio'), isFalse);
    expect(map['displayId'], isNull);
  });

  test('unsupported audio source is rejected before recording starts',
      () async {
    await expectLater(
      BixatScreenRecorder.start(
          const RecordingOptions(audio: AudioSource.microphone)),
      throwsA(isA<ScreenRecorderException>()
          .having((e) => e.code, 'code', 'unsupported')),
    );
    expect(BixatScreenRecorder.isRecording, isFalse);
  });

  test('new options default to today\'s behaviour', () {
    const o = RecordingOptions();
    expect(o.onlyThisApp, isFalse);
    expect(o.excludeThisApp, isFalse);
    expect(o.onWebChunk, isNull);
    expect(o.keepWebChunks, isTrue);
    expect(o.webChunkInterval, const Duration(seconds: 1));
  });

  test('toMap sends onlyThisApp but no web-only options', () {
    final map = RecordingOptions(
      onlyThisApp: true,
      onWebChunk: (_) {},
      keepWebChunks: false,
      webChunkInterval: const Duration(milliseconds: 250),
    ).toMap();
    expect(map['onlyThisApp'], isTrue);
    expect(map.keys.where((k) => k.toLowerCase().contains('web')), isEmpty);
    expect(map.values.whereType<Function>(), isEmpty,
        reason: 'callbacks must not go over the method channel');
    expect(const RecordingOptions().toMap()['onlyThisApp'], isFalse);
  });

  test('toMap sends excludeThisApp', () {
    expect(
        const RecordingOptions(excludeThisApp: true).toMap()['excludeThisApp'],
        isTrue);
    expect(const RecordingOptions().toMap()['excludeThisApp'], isFalse);
  });

  test('toMap sends cursorTrackPath (macOS writes the track)', () {
    expect(
        const RecordingOptions(cursorTrackPath: '/tmp/p/cursor.ndjson')
            .toMap()['cursorTrackPath'],
        '/tmp/p/cursor.ndjson');
    final none = const RecordingOptions().toMap();
    expect(none.containsKey('cursorTrackPath'), isTrue);
    expect(none['cursorTrackPath'], isNull);
  });

  test('toMap sends captureKeys, off by default', () {
    expect(const RecordingOptions().toMap()['captureKeys'], isFalse);
    expect(const RecordingOptions(captureKeys: true).toMap()['captureKeys'],
        isTrue);
  });

  test('native platforms ignore the web options', () async {
    final chunks = <Uint8List>[];
    calls.clear();
    await BixatScreenRecorder.start(RecordingOptions(
      onWebChunk: chunks.add,
      keepWebChunks: false,
      webChunkInterval: const Duration(milliseconds: 100),
    ));
    final video = await BixatScreenRecorder.stop();
    expect(chunks, isEmpty);
    expect(video.path, '/tmp/x.mp4');
    expect(BixatScreenRecorder.webMimeType, isNull);
    final start = calls.firstWhere((c) => c.method == 'start');
    expect((start.arguments as Map)['onlyThisApp'], isFalse);
  },
      // Uses the method-channel recorder, which only macOS hosts get (CI's
      // Linux host is unsupported in this release).
      skip: Platform.isMacOS ? false : 'needs a macOS host');

  test('stop() passes the first frame host time through (macOS)', () async {
    stopResult = {
      'path': '/tmp/x.mp4',
      'durationMs': 1000,
      'hasAudio': false,
      'firstFrameHostTime': 1234.5,
    };
    await BixatScreenRecorder.start(const RecordingOptions());
    final video = await BixatScreenRecorder.stop();
    expect(video.firstFrameHostTime, 1234.5);

    stopResult = {'path': '/tmp/x.mp4', 'durationMs': 1000};
    await BixatScreenRecorder.start(const RecordingOptions());
    expect((await BixatScreenRecorder.stop()).firstFrameHostTime, isNull);
  }, skip: Platform.isMacOS ? false : 'needs a macOS host');

  test('start() sends cursorTrackPath and stop() maps cursorEmbedded (macOS)',
      () async {
    calls.clear();
    stopResult = {
      'path': '/tmp/x.mp4',
      'durationMs': 1000,
      'cursorEmbedded': true,
    };
    await BixatScreenRecorder.start(
        const RecordingOptions(cursorTrackPath: '/tmp/p/cursor.ndjson'));
    final video = await BixatScreenRecorder.stop();
    final start = calls.firstWhere((c) => c.method == 'start');
    expect((start.arguments as Map)['cursorTrackPath'], '/tmp/p/cursor.ndjson');
    expect(video.cursorEmbedded, isTrue);

    stopResult = {'path': '/tmp/x.mp4', 'durationMs': 1000};
    await BixatScreenRecorder.start(const RecordingOptions());
    expect((await BixatScreenRecorder.stop()).cursorEmbedded, isFalse);
  }, skip: Platform.isMacOS ? false : 'needs a macOS host');
}

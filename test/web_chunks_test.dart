// Browser-only. Needs Chrome flags that auto-accept the screen picker:
//   CHROME_EXECUTABLE=tool/chrome_for_tests.sh \
//     flutter test --platform chrome test/web_chunks_test.dart
// ignore_for_file: avoid_print
@TestOn('browser')
library;

import 'dart:async';
import 'dart:js_interop';
import 'dart:typed_data';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:web/web.dart' as web;

/// Loads [bytes] into a <video> and returns its (width, height, duration).
Future<(int, int, double)> probe(List<Uint8List> parts, String mime) async {
  final blob = web.Blob(parts.map((p) => p.toJS).toList().toJS,
      web.BlobPropertyBag(type: mime));
  final url = web.URL.createObjectURL(blob);
  final v = web.HTMLVideoElement()
    ..muted = true
    ..preload = 'auto'
    ..src = url;
  final ready = Completer<void>();
  v.onloadedmetadata = ((web.Event _) => ready.complete()).toJS;
  v.onerror = ((web.Event _) =>
      ready.completeError('cannot decode: ${v.error?.message}')).toJS;
  await ready.future.timeout(const Duration(seconds: 10));
  // WebM from MediaRecorder reports Infinity until you seek past the end.
  var d = v.duration;
  if (d.isInfinite) {
    final seeked = Completer<void>();
    v.onseeked = ((web.Event _) => seeked.complete()).toJS;
    v.currentTime = 1e9;
    await seeked.future.timeout(const Duration(seconds: 10));
    d = v.duration;
  }
  web.URL.revokeObjectURL(url);
  return (v.videoWidth, v.videoHeight, d);
}

/// Something that changes on screen, so chunks aren't all empty.
Timer animate() {
  final box = web.document.createElement('div') as web.HTMLElement
    ..style.cssText = 'width:200px;height:200px;background:red';
  web.document.body!.append(box);
  var i = 0;
  return Timer.periodic(const Duration(milliseconds: 50), (_) {
    box.style.background = (i++).isEven ? 'red' : 'blue';
  });
}

void main() {
  test('chunks arrive in order, the last one before stop() returns', () async {
    final chunks = <Uint8List>[];
    var stopped = false;
    var lateChunks = 0;
    final t = animate();
    await BixatScreenRecorder.start(RecordingOptions(
      webChunkInterval: const Duration(milliseconds: 250),
      onWebChunk: (b) {
        if (stopped) lateChunks++;
        chunks.add(b);
      },
    ));
    // Known before the first chunk, so an upload can be named up front.
    final mime = BixatScreenRecorder.webMimeType;
    expect(mime, anyOf('video/mp4', 'video/webm'));
    expect(chunks, isEmpty);

    await Future<void>.delayed(const Duration(seconds: 2));
    final video = await BixatScreenRecorder.stop();
    stopped = true;
    t.cancel();
    await Future<void>.delayed(const Duration(milliseconds: 500));

    final total = chunks.fold<int>(0, (n, c) => n + c.length);
    print('BIXAT_CHUNKS keep=true $mime count=${chunks.length} bytes=$total '
        'video=${video.bytes!.length}');
    expect(lateChunks, 0, reason: 'a chunk arrived after stop() returned');
    // Chrome's MP4 recorder ignores the timeslice and cuts a fragment about
    // every 5 s, so a 2 s recording may arrive as just 1-2 chunks.
    expect(chunks, isNotEmpty);
    expect(video.mimeType, mime);
    // In order and complete: the pieces concatenated are the whole file.
    final joined = Uint8List(total);
    var o = 0;
    for (final c in chunks) {
      joined.setRange(o, o += c.length, c);
    }
    expect(joined, video.bytes);
    expect(video.url, isNotNull);
    await BixatScreenRecorder.disposeVideo(video);
  });

  test('keepWebChunks: false returns no bytes; the chunks are the video',
      () async {
    final chunks = <Uint8List>[];
    final t = animate();
    await BixatScreenRecorder.start(RecordingOptions(
      keepWebChunks: false,
      webChunkInterval: const Duration(milliseconds: 500),
      onWebChunk: chunks.add,
    ));
    final mime = BixatScreenRecorder.webMimeType!;
    await Future<void>.delayed(const Duration(seconds: 3));
    final video = await BixatScreenRecorder.stop();
    t.cancel();

    expect(video.bytes, isNull);
    expect(video.url, isNull);
    expect(video.mimeType, mime);
    expect(video.duration.inMilliseconds, greaterThan(2500));

    final (w, h, d) = await probe(chunks, mime);
    print('BIXAT_CHUNKS keep=false $mime count=${chunks.length} '
        'decoded=${w}x$h ${d.toStringAsFixed(2)}s');
    expect(w, greaterThan(0));
    expect(h, greaterThan(0));
    expect(d, greaterThan(2.0), reason: 'all 3 s should be in the chunks');
  });

  test('chunks arrive while recording, not only at stop()', () async {
    final arrived = <int>[];
    final sw = Stopwatch()..start();
    final t = animate();
    await BixatScreenRecorder.start(RecordingOptions(
      keepWebChunks: false,
      onWebChunk: (b) => arrived.add(sw.elapsedMilliseconds),
    ));
    final startedAt = sw.elapsedMilliseconds;
    await Future<void>.delayed(const Duration(seconds: 12));
    final stopAt = sw.elapsedMilliseconds;
    await BixatScreenRecorder.stop();
    t.cancel();
    print('BIXAT_CHUNKS timing ${BixatScreenRecorder.webMimeType} '
        'start=${startedAt}ms stop=${stopAt}ms chunks=$arrived');
    expect(arrived.where((ms) => ms < stopAt).length, greaterThanOrEqualTo(2),
        reason: 'expected pieces during the 12 s, not just at the end');
  });

  test('pause leaves the paused time out of the file and duration', () async {
    final t = animate();
    await BixatScreenRecorder.start(const RecordingOptions());
    await Future<void>.delayed(const Duration(milliseconds: 1500));
    await BixatScreenRecorder.pause();
    expect(BixatScreenRecorder.isPaused, isTrue);
    await Future<void>.delayed(const Duration(seconds: 2));
    await BixatScreenRecorder.resume();
    await Future<void>.delayed(const Duration(milliseconds: 1500));
    final video = await BixatScreenRecorder.stop();
    t.cancel();

    final (_, _, d) = await probe([video.bytes!], video.mimeType);
    print('BIXAT_PAUSE ${video.mimeType} duration=${video.duration} '
        'decoded=${d.toStringAsFixed(2)}s');
    expect(video.duration.inMilliseconds, inInclusiveRange(2800, 3500));
    expect(d, inInclusiveRange(2.5, 3.8), reason: 'the 2 s pause is in the file');
    await BixatScreenRecorder.disposeVideo(video);
  });

  test('without onWebChunk the result is unchanged (bytes + url)', () async {
    await BixatScreenRecorder.start(const RecordingOptions());
    await Future<void>.delayed(const Duration(seconds: 1));
    final video = await BixatScreenRecorder.stop();
    expect(video.bytes, isNotEmpty);
    expect(video.url, startsWith('blob:'));
    await BixatScreenRecorder.disposeVideo(video);
  });
}

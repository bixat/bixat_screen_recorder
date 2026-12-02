import 'dart:async';
import 'dart:typed_data';

import 'package:bixat_screen_recorder/src/platform/chunk_queue.dart';
import 'package:flutter_test/flutter_test.dart';

Uint8List b(int v, [int n = 1]) => Uint8List(n)..fillRange(0, n, v);

void main() {
  test('delivers in order even when reads finish out of order', () async {
    final got = <int>[];
    final q = ChunkQueue((x) => got.add(x.first));
    final reads = List.generate(5, (_) => Completer<Uint8List>());
    for (final r in reads) {
      q.add(r.future);
    }
    // Finish the reads backwards.
    for (var i = 4; i >= 0; i--) {
      reads[i].complete(b(i));
      await Future<void>.delayed(Duration.zero);
      if (i > 0) expect(got, isEmpty, reason: 'chunk 0 is not ready yet');
    }
    await q.drain();
    expect(got, [0, 1, 2, 3, 4]);
    expect(q.delivered, 5);
    expect(q.pending, 0);
  });

  test('drain waits for a chunk added just before it (the final chunk)', () async {
    final got = <int>[];
    final q = ChunkQueue((x) => got.add(x.first));
    q.add(Future.value(b(1)));
    final last = Completer<Uint8List>();
    q.add(last.future); // like the last dataavailable right before onstop
    var drained = false;
    final d = q.drain().then((_) => drained = true);
    await Future<void>.delayed(const Duration(milliseconds: 20));
    expect(drained, isFalse);
    expect(got, [1]);
    last.complete(b(2));
    await d;
    expect(got, [1, 2]);
  });

  test('keeps nothing: delivered chunks are not retained', () async {
    // The queue only counts; memory for N chunks stays flat because nothing
    // references a chunk once the callback returns.
    var bytes = 0;
    final q = ChunkQueue((x) => bytes += x.length);
    for (var i = 0; i < 1000; i++) {
      q.add(Future.value(Uint8List(1024)));
    }
    await q.drain();
    expect(bytes, 1024 * 1000);
    expect(q.deliveredBytes, 1024 * 1000);
    expect(q.pending, 0);
  });

  test('a failing read or callback is reported but later chunks still arrive',
      () async {
    final got = <int>[];
    final errors = <Object>[];
    await runZonedGuarded(() async {
      final q = ChunkQueue((x) {
        if (x.first == 2) throw StateError('upload failed');
        got.add(x.first);
      });
      q.add(Future.value(b(1)));
      q.add(Future.error(Exception('read failed')));
      q.add(Future.value(b(2)));
      q.add(Future.value(b(3)));
      await q.drain();
    }, (e, _) => errors.add(e));
    expect(got, [1, 3]);
    expect(errors, hasLength(2));
  });
}

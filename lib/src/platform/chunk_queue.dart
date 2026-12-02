import 'dart:async';
import 'dart:typed_data';

/// Delivers recording chunks to a callback in the order they were produced,
/// even though reading each chunk's bytes is asynchronous
/// (`Blob.arrayBuffer()`) and reads may finish out of order.
///
/// Pure Dart (no browser APIs) so the ordering and "deliver the last chunk
/// before stop() returns" rules can be unit-tested on the VM.
class ChunkQueue {
  ChunkQueue(this.onChunk);

  final void Function(Uint8List bytes) onChunk;

  Future<void> _tail = Future<void>.value();
  int _pending = 0;

  /// Chunks handed to [onChunk] so far.
  int delivered = 0;

  /// Bytes handed to [onChunk] so far.
  int deliveredBytes = 0;

  /// Chunks added but not yet delivered.
  int get pending => _pending;

  /// Queues a chunk. [bytes] starts reading now; delivery waits for every
  /// earlier chunk. An error reading a chunk, or thrown by [onChunk], goes
  /// to the current zone's error handler and doesn't stop later chunks.
  void add(Future<Uint8List> bytes) {
    _pending++;
    // Don't let an early failure count as unhandled before its turn.
    bytes.ignore();
    _tail = _tail.then((_) async {
      try {
        final b = await bytes;
        delivered++;
        deliveredBytes += b.length;
        onChunk(b);
      } catch (e, st) {
        Zone.current.handleUncaughtError(e, st);
      } finally {
        _pending--;
      }
    });
  }

  /// Completes once every chunk added so far has been delivered.
  Future<void> drain() => _tail;
}

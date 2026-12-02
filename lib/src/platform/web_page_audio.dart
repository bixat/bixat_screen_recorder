import 'dart:js_interop';
import 'dart:js_interop_unsafe';

import 'package:web/web.dart' as web;

/// The page's own audio, captured with Web Audio so it works in every
/// browser, including Safari and Firefox, which can't share tab/system audio.
///
/// One AudioContext lives for the whole page:
///
///   <audio>/<video> ──► MediaElementSource ──┬──► speakers (stays audible)
///                                            └──► capture ──► recording(s)
///   MediaStream ─────► MediaStreamSource ──────► capture
///
/// `createMediaElementSource` can't be undone: from then on the element only
/// plays through this context. That's why the context is never closed and
/// why cross-origin elements without CORS are refused (they'd go silent).
class WebPageAudio {
  WebPageAudio._() : ctx = web.AudioContext() {
    _capture = ctx.createGain();
    // A context created outside a user gesture starts suspended, which would
    // also pause attached elements' sound. Resume on the next interaction.
    final resume = ((web.Event _) => this.resume()).toJS;
    for (final type in const ['pointerdown', 'keydown', 'touchend']) {
      web.document.addEventListener(type, resume);
    }
  }

  static WebPageAudio? _instance;

  static bool get available => web.window.has('AudioContext');

  /// Created lazily so pages that never record audio don't pay for it.
  static WebPageAudio get instance => _instance ??= WebPageAudio._();

  /// Null until something created the instance.
  static WebPageAudio? get existing => _instance;

  final web.AudioContext ctx;
  late final web.GainNode _capture;
  final List<(JSObject, web.AudioNode, bool)> _sources = [];

  bool get hasSources => _sources.isNotEmpty;

  void resume() {
    if (ctx.state != 'running') ctx.resume();
  }

  /// Attaches an `HTMLMediaElement` (`<audio>`/`<video>`) or a `MediaStream`
  /// with audio tracks. Returns false if it can't be captured safely.
  bool attach(JSObject source) {
    if (_find(source) != null) return true;
    final web.AudioNode node;
    final bool isElement;
    if (source.instanceOfString('HTMLMediaElement')) {
      final element = source as web.HTMLMediaElement;
      if (!_canCapture(element)) return false;
      node = ctx.createMediaElementSource(element);
      node.connect(ctx.destination); // keep it audible for the user
      isElement = true;
    } else if (source.instanceOfString('MediaStream')) {
      final stream = source as web.MediaStream;
      if (stream.getAudioTracks().length == 0) return false;
      node = ctx.createMediaStreamSource(stream); // already audible elsewhere
      isElement = false;
    } else {
      throw ArgumentError.value(
          source, 'source', 'Expected an HTMLMediaElement or a MediaStream');
    }
    node.connect(_capture);
    _sources.add((source, node, isElement));
    resume();
    return true;
  }

  /// Stops recording [source]. An element keeps playing normally.
  void detach(JSObject source) {
    final entry = _find(source);
    if (entry == null) return;
    final (_, node, isElement) = entry;
    if (isElement) {
      node.disconnect(_capture);
    } else {
      node.disconnect();
    }
    _sources.remove(entry);
  }

  /// Attaches every `<audio>`/`<video>` currently in the document.
  int attachAllInDocument() {
    var count = 0;
    final list = web.document.querySelectorAll('audio, video');
    for (var i = 0; i < list.length; i++) {
      final node = list.item(i);
      if (node != null && attach(node as JSObject)) count++;
    }
    return count;
  }

  void connectTo(web.AudioNode destination) => _capture.connect(destination);

  void disconnectFrom(web.AudioNode destination) {
    try {
      _capture.disconnect(destination);
    } catch (_) {
      // already disconnected
    }
  }

  (JSObject, web.AudioNode, bool)? _find(JSObject source) {
    for (final e in _sources) {
      if (e.$1.strictEquals(source).toDart) return e;
    }
    return null;
  }

  /// Cross-origin media without CORS would output silence through Web Audio,
  /// and the user would stop hearing it too.
  static bool _canCapture(web.HTMLMediaElement element) {
    if (element.crossOrigin != null) return true; // fetched in CORS mode
    final src = element.currentSrc.isNotEmpty ? element.currentSrc : element.src;
    if (src.isEmpty) return false; // can't tell yet: attach once it has a source
    final uri = Uri.tryParse(src);
    if (uri == null) return false;
    if (uri.scheme == 'blob' || uri.scheme == 'data') return true;
    if (uri.scheme != 'http' && uri.scheme != 'https') return false;
    return uri.origin == web.window.location.origin;
  }
}

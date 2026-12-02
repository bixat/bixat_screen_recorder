import 'dart:convert';
import 'dart:js_interop';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:web/web.dart' as web;

class TestTone {
  static web.HTMLAudioElement? _element;

  static bool get available => true;
  static bool get playing => !(_element?.paused ?? true);

  static Future<void> toggle() async {
    final el = _element ??= _create();
    if (el.paused) {
      await el.play().toDart;
    } else {
      el.pause();
    }
  }

  static web.HTMLAudioElement _create() {
    final el = web.HTMLAudioElement()
      ..src = _wav(440)
      ..loop = true;
    web.document.body!.append(el);
    // Record this element as part of AudioSource.system / both.
    BixatScreenRecorder.attachWebAudio(el);
    return el;
  }

  /// 2 s, 16-bit mono sine tone as a same-origin data: URL.
  static String _wav(double hz, {int rate = 44100}) {
    final n = rate * 2;
    final b = ByteData(44 + n * 2);
    void s(int o, String v) {
      for (var i = 0; i < v.length; i++) {
        b.setUint8(o + i, v.codeUnitAt(i));
      }
    }

    s(0, 'RIFF');
    b.setUint32(4, 36 + n * 2, Endian.little);
    s(8, 'WAVEfmt ');
    b.setUint32(16, 16, Endian.little);
    b.setUint16(20, 1, Endian.little);
    b.setUint16(22, 1, Endian.little);
    b.setUint32(24, rate, Endian.little);
    b.setUint32(28, rate * 2, Endian.little);
    b.setUint16(32, 2, Endian.little);
    b.setUint16(34, 16, Endian.little);
    s(36, 'data');
    b.setUint32(40, n * 2, Endian.little);
    for (var i = 0; i < n; i++) {
      b.setInt16(44 + i * 2, (math.sin(2 * math.pi * hz * i / rate) * 8000).round(),
          Endian.little);
    }
    return 'data:audio/wav;base64,${base64Encode(b.buffer.asUint8List())}';
  }
}

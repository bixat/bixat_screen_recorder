// Browser-only. Needs Chrome flags that auto-accept the screen picker:
//   CHROME_EXECUTABLE=tool/chrome_for_tests.sh \
//     flutter test --platform chrome test/web_page_audio_test.dart
// ignore_for_file: avoid_print
@TestOn('browser')
library;

import 'dart:convert';
import 'dart:js_interop';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:web/web.dart' as web;

/// 16-bit mono WAV with a sine tone, as a same-origin `data:` URL.
String toneWavUrl(double hz, {int seconds = 6, int rate = 44100}) {
  final n = seconds * rate;
  final b = ByteData(44 + n * 2);
  void str(int o, String s) {
    for (var i = 0; i < s.length; i++) {
      b.setUint8(o + i, s.codeUnitAt(i));
    }
  }

  str(0, 'RIFF');
  b.setUint32(4, 36 + n * 2, Endian.little);
  str(8, 'WAVEfmt ');
  b.setUint32(16, 16, Endian.little);
  b.setUint16(20, 1, Endian.little);
  b.setUint16(22, 1, Endian.little);
  b.setUint32(24, rate, Endian.little);
  b.setUint32(28, rate * 2, Endian.little);
  b.setUint16(32, 2, Endian.little);
  b.setUint16(34, 16, Endian.little);
  str(36, 'data');
  b.setUint32(40, n * 2, Endian.little);
  for (var i = 0; i < n; i++) {
    b.setInt16(44 + i * 2, (math.sin(2 * math.pi * hz * i / rate) * 12000).round(),
        Endian.little);
  }
  return 'data:audio/wav;base64,${base64Encode(b.buffer.asUint8List())}';
}

/// Goertzel: relative power of [hz] in [x].
double power(Float32List x, int rate, double hz) {
  final k = 2 * math.cos(2 * math.pi * hz / rate);
  var s1 = 0.0, s2 = 0.0;
  for (final v in x) {
    final s0 = v + k * s1 - s2;
    s2 = s1;
    s1 = s0;
  }
  return (s1 * s1 + s2 * s2 - k * s1 * s2) / x.length;
}

void main() {
  test('refuses media that would go silent', () {
    final crossOrigin = web.HTMLAudioElement()..src = 'https://example.com/a.mp3';
    expect(BixatScreenRecorder.attachWebAudio(crossOrigin), isFalse);
    expect(BixatScreenRecorder.attachWebAudio(web.HTMLAudioElement()), isFalse,
        reason: 'no source yet');
    expect(() => BixatScreenRecorder.attachWebAudio(web.document.createElement('div')),
        throwsArgumentError);
  });

  test('system audio on web is offered in every browser', () async {
    expect(await BixatScreenRecorder.supportedAudioSources(),
        containsAll([AudioSource.system, AudioSource.both]));
  });

  test('records page audio: an <audio> element and a Web Audio stream', () async {
    // 440 Hz from an <audio> element.
    final element = web.HTMLAudioElement()
      ..src = toneWavUrl(440)
      ..loop = true;
    web.document.body!.append(element);
    expect(BixatScreenRecorder.attachWebAudio(element), isTrue);
    await element.play().toDart;

    // 880 Hz from the app's own AudioContext, handed over as a MediaStream.
    final appCtx = web.AudioContext();
    final osc = appCtx.createOscillator()..frequency.value = 880;
    final gain = appCtx.createGain()..gain.value = 0.3;
    final out = appCtx.createMediaStreamDestination();
    osc.connect(gain);
    gain.connect(out);
    osc.start();
    expect(BixatScreenRecorder.attachWebAudio(out.stream), isTrue);

    await BixatScreenRecorder.start(const RecordingOptions(audio: AudioSource.system));
    await Future<void>.delayed(const Duration(seconds: 3));
    final video = await BixatScreenRecorder.stop();

    element.pause();
    osc.stop();
    print('BIXAT_WEB ${video.mimeType} ${video.bytes!.length} bytes '
        '${video.duration.inMilliseconds}ms audio=${video.hasAudio}');
    expect(video.hasAudio, isTrue);

    // Decode the recording's audio and look for both tones.
    final decoded = await web.AudioContext()
        .decodeAudioData(video.bytes!.buffer.toJS)
        .toDart;
    final samples = decoded.getChannelData(0).toDart;
    final rate = decoded.sampleRate.round();
    // Skip the first 0.5 s (encoder warm-up).
    final x = Float32List.sublistView(samples, rate ~/ 2);
    final p440 = power(x, rate, 440);
    final p880 = power(x, rate, 880);
    final p1500 = power(x, rate, 1500); // control: nothing plays here
    print('BIXAT_WEB power 440=$p440 880=$p880 1500=$p1500 '
        'seconds=${decoded.duration}');
    expect(p440, greaterThan(p1500 * 100), reason: '<audio> tone missing');
    expect(p880, greaterThan(p1500 * 100), reason: 'MediaStream tone missing');

    BixatScreenRecorder.detachWebAudio(element);
    await BixatScreenRecorder.disposeVideo(video);
  });
}

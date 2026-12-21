import 'dart:async';
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge.dart';

import '../models.dart';
import '../rust/api/recorder.dart' as rust;
import '../rust/frb_generated.dart';
import 'recorder_platform.dart';

/// The Rust functions [DesktopRecorder] calls. Tests pass a fake; the app
/// uses [FrbDesktopRustApi].
abstract class DesktopRustApi {
  Future<void> init();
  Future<bool> isSupported();
  Future<List<rust.AudioMode>> supportedAudio();
  Future<List<rust.DisplayInfo>> getDisplays();
  Future<void> startRecording(rust.RecordingConfig config);
  Future<rust.RecordingResult> stopRecording();
  Future<void> pauseRecording();
  Future<void> resumeRecording();
  Stream<rust.CaptureEvent> captureEvents();
}

/// [DesktopRustApi] backed by the generated flutter_rust_bridge bindings.
class FrbDesktopRustApi implements DesktopRustApi {
  static Future<void>? _init;

  @override
  Future<void> init() => _init ??= RustLib.init();

  @override
  Future<bool> isSupported() => rust.isSupported();

  @override
  Future<List<rust.AudioMode>> supportedAudio() => rust.supportedAudio();

  @override
  Future<List<rust.DisplayInfo>> getDisplays() => rust.getDisplays();

  @override
  Future<void> startRecording(rust.RecordingConfig config) =>
      rust.startRecording(config: config);

  @override
  Future<rust.RecordingResult> stopRecording() => rust.stopRecording();

  @override
  Future<void> pauseRecording() => rust.pauseRecording();

  @override
  Future<void> resumeRecording() => rust.resumeRecording();

  @override
  Stream<rust.CaptureEvent> captureEvents() => rust.captureEvents();
}

/// Windows / Linux: capture and encoding happen in Rust.
class DesktopRecorder extends RecorderPlatform {
  DesktopRecorder({DesktopRustApi? api}) : _api = api ?? FrbDesktopRustApi();

  final DesktopRustApi _api;

  late final Stream<String> _captureEnded = _listenCaptureEnded();

  /// Error codes Rust puts before the first `:` of an error message.
  static const _codes = {
    'unsupported',
    'encoder_missing',
    'already_recording',
    'not_recording',
    'cancelled',
    'failed',
  };

  Stream<String> _listenCaptureEnded() {
    final controller = StreamController<String>.broadcast();
    () async {
      await _api.init();
      await for (final event in _api.captureEvents()) {
        switch (event) {
          case rust.CaptureEvent_Ended(:final reason):
            controller.add(reason);
        }
      }
    }()
        .catchError((Object e, StackTrace s) => controller.addError(e, s));
    return controller.stream;
  }

  @override
  Stream<String> get onCaptureEnded => _captureEnded;

  @override
  Future<bool> isSupported() => _guard(() async {
        if (!await _loaded()) return false;
        return _api.isSupported();
      });

  /// Whether the native library loaded. Queries answer "nothing supported"
  /// when it didn't (e.g. `flutter test` on a Linux/Windows host), so
  /// `start` rejects unsupported options before any native call; `start` and
  /// `stop` themselves still report the load error as `failed`.
  Future<bool> _loaded() async {
    try {
      await _api.init();
      return true;
    } catch (_) {
      return false;
    }
  }

  /// Neither Windows nor Linux asks for a screen-recording permission up
  /// front (Wayland's portal asks on every start).
  @override
  Future<bool> hasPermission() async => true;

  @override
  Future<bool> requestPermission() async => true;

  @override
  Future<List<RecorderDisplay>> getDisplays() => _guard(() async {
        if (!await _loaded()) return const [];
        return [
          for (final d in await _api.getDisplays())
            RecorderDisplay(id: d.id, title: d.title),
        ];
      });

  @override
  Future<Set<AudioSource>> supportedAudioSources() => _guard(() async {
        if (!await _loaded()) return const {AudioSource.none};
        return {for (final m in await _api.supportedAudio()) _fromMode(m)};
      });

  @override
  Future<void> start(RecordingOptions options) async {
    await _guard(_api.init);
    final path = options.outputPath ??
        '${Directory.systemTemp.path}${Platform.pathSeparator}'
            'bixat_recording_${DateTime.now().millisecondsSinceEpoch}.mp4';
    await _guard(() => _api.startRecording(rust.RecordingConfig(
          outputPath: path,
          fps: options.fps,
          displayId: options.displayId,
          showCursor: options.showCursor,
          maxResolution: options.maxResolution,
          bitrateKbps: options.bitrateKbps,
          audio: _toMode(options.audio),
          excludeThisApp: options.excludeThisApp,
          cursorTrackPath: options.cursorTrackPath,
          captureKeys: options.captureKeys,
        )));
  }

  @override
  Future<RecordedVideo> stop() async {
    await _guard(_api.init);
    final r = await _guard(_api.stopRecording);
    return RecordedVideo(
      path: r.path,
      mimeType: 'video/mp4',
      duration: Duration(milliseconds: r.durationMs.toInt()),
      width: r.width,
      height: r.height,
      hasAudio: r.hasAudio,
      firstFrameHostTime: r.firstFrameHostTime,
      cursorEmbedded: r.cursorEmbedded,
    );
  }

  @override
  Future<void> pause() async {
    await _guard(_api.init);
    await _guard(_api.pauseRecording);
  }

  @override
  Future<void> resume() async {
    await _guard(_api.init);
    await _guard(_api.resumeRecording);
  }

  /// Turns a Rust `"<code>: <message>"` error into a [ScreenRecorderException].
  /// Anything else (a Rust panic, the library failing to load) becomes a
  /// `failed` one, so callers only ever see [ScreenRecorderException].
  Future<T> _guard<T>(Future<T> Function() call) async {
    try {
      return await call();
    } on AnyhowException catch (e) {
      throw _exception(e.message);
    } on ScreenRecorderException {
      rethrow;
    } on PanicException catch (e) {
      throw ScreenRecorderException('failed', 'Rust panic: ${e.message}');
    } catch (e) {
      throw ScreenRecorderException('failed', e.toString());
    }
  }

  static ScreenRecorderException _exception(String text) {
    final colon = text.indexOf(':');
    if (colon > 0) {
      final code = text.substring(0, colon);
      if (_codes.contains(code)) {
        return ScreenRecorderException(code, text.substring(colon + 1).trim());
      }
    }
    return ScreenRecorderException('failed', text);
  }

  static rust.AudioMode _toMode(AudioSource s) => switch (s) {
        AudioSource.none => rust.AudioMode.none,
        AudioSource.microphone => rust.AudioMode.mic,
        AudioSource.system => rust.AudioMode.system,
        AudioSource.both => rust.AudioMode.both,
      };

  static AudioSource _fromMode(rust.AudioMode m) => switch (m) {
        rust.AudioMode.none => AudioSource.none,
        rust.AudioMode.mic => AudioSource.microphone,
        rust.AudioMode.system => AudioSource.system,
        rust.AudioMode.both => AudioSource.both,
      };
}

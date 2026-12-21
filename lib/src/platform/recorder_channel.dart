import 'dart:io' show Platform;

import 'package:flutter/services.dart';

import '../models.dart';
import 'recorder_platform.dart';

/// Native implementations behind a MethodChannel:
/// * Android: MediaProjection + MediaCodec/MediaMuxer
/// * iOS: ReplayKit + AVAssetWriter
/// * macOS: ScreenCaptureKit + AVAssetWriter
class ChannelRecorder extends RecorderPlatform {
  static const _channel = MethodChannel('bixat_screen_recorder');

  Future<T?> _invoke<T>(String method, [Object? args]) async {
    try {
      return await _channel.invokeMethod<T>(method, args);
    } on PlatformException catch (e) {
      throw ScreenRecorderException(e.code, e.message ?? e.code);
    }
  }

  @override
  Future<bool> isSupported() async =>
      await _invoke<bool>('isSupported') ?? false;

  @override
  Future<bool> hasPermission() async =>
      await _invoke<bool>('hasPermission') ?? false;

  /// Android/iOS: microphone (screen consent is asked on every [start]).
  /// macOS: Screen Recording permission.
  @override
  Future<bool> requestPermission() async =>
      await _invoke<bool>('requestPermission') ?? false;

  @override
  Future<bool> hasInputMonitoringPermission() async => !Platform.isMacOS
      ? true
      : await _invoke<bool>('hasInputMonitoringPermission') ?? false;

  /// macOS: shows the Input Monitoring prompt the first time.
  @override
  Future<bool> requestInputMonitoringPermission() async => !Platform.isMacOS
      ? true
      : await _invoke<bool>('requestInputMonitoringPermission') ?? false;

  @override
  Future<List<RecorderDisplay>> getDisplays() async {
    final list = await _invoke<List<Object?>>('getDisplays') ?? const [];
    return [
      for (final d in list.cast<Map<Object?, Object?>>())
        RecorderDisplay(
            id: (d['id'] as num).toInt(), title: d['title'] as String),
    ];
  }

  @override
  Future<Set<AudioSource>> supportedAudioSources() async {
    final names =
        await _invoke<List<Object?>>('supportedAudioSources') ?? const [];
    return {
      AudioSource.none,
      for (final n in names) ...AudioSource.values.where((s) => s.name == n),
    };
  }

  @override
  Future<void> start(RecordingOptions options) =>
      _invoke<void>('start', options.toMap());

  @override
  Future<void> pause() => _invoke<void>('pause');

  @override
  Future<void> resume() => _invoke<void>('resume');

  @override
  Future<RecordedVideo> stop() async {
    final r = await _invoke<Map<Object?, Object?>>('stop');
    if (r == null) {
      throw ScreenRecorderException('failed', 'No result from platform');
    }
    return RecordedVideo(
      path: r['path'] as String,
      mimeType: 'video/mp4',
      duration: Duration(milliseconds: (r['durationMs'] as num).toInt()),
      width: (r['width'] as num?)?.toInt(),
      height: (r['height'] as num?)?.toInt(),
      hasAudio: r['hasAudio'] as bool? ?? false,
      firstFrameHostTime: (r['firstFrameHostTime'] as num?)?.toDouble(),
      cursorEmbedded: r['cursorEmbedded'] as bool? ?? false,
    );
  }
}

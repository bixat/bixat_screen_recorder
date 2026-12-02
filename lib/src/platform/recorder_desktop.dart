import 'dart:io';

import '../models.dart';
import '../rust/api/recorder.dart' as rust;
import '../rust/frb_generated.dart';
import 'recorder_platform.dart';

/// Windows / Linux: capture + H.264/MP4 encoding happen in Rust.
class DesktopRecorder extends RecorderPlatform {
  static Future<void>? _init;

  Future<void> _ensureInit() => _init ??= RustLib.init();

  @override
  Future<bool> isSupported() async {
    await _ensureInit();
    return rust.isSupported();
  }

  @override
  Future<bool> hasPermission() async {
    await _ensureInit();
    return rust.hasPermission();
  }

  @override
  Future<bool> requestPermission() async {
    await _ensureInit();
    return rust.requestPermission();
  }

  @override
  Future<List<RecorderDisplay>> getDisplays() async {
    await _ensureInit();
    final displays = await rust.getDisplays();
    return [
      for (final d in displays) RecorderDisplay(id: d.id, title: d.title),
    ];
  }

  /// Desktop audio is not implemented yet.
  @override
  Future<Set<AudioSource>> supportedAudioSources() async => {AudioSource.none};

  @override
  Future<void> start(RecordingOptions options) async {
    await _ensureInit();
    if (await rust.isRecording()) {
      throw ScreenRecorderException(
          'already_recording', 'A recording is already in progress');
    }
    if (!await rust.hasPermission() && !await rust.requestPermission()) {
      throw ScreenRecorderException(
        'permission_denied',
        'Screen recording permission was not granted.',
      );
    }
    final path = options.outputPath ??
        '${Directory.systemTemp.path}${Platform.pathSeparator}'
            'bixat_recording_${DateTime.now().millisecondsSinceEpoch}.mp4';
    try {
      await rust.startRecording(
        config: rust.RecordingConfig(
          outputPath: path,
          fps: options.fps,
          displayId: options.displayId,
          showCursor: options.showCursor,
          maxResolution: options.maxResolution,
          bitrateKbps: options.bitrateKbps,
        ),
      );
    } catch (e) {
      throw ScreenRecorderException('failed', e.toString());
    }
  }

  @override
  Future<RecordedVideo> stop() async {
    await _ensureInit();
    if (!await rust.isRecording()) {
      throw ScreenRecorderException('not_recording', 'No recording in progress');
    }
    try {
      final r = await rust.stopRecording();
      return RecordedVideo(
        path: r.path,
        mimeType: 'video/mp4',
        duration: Duration(milliseconds: r.durationMs.toInt()),
        width: r.width,
        height: r.height,
      );
    } catch (e) {
      throw ScreenRecorderException('failed', e.toString());
    }
  }
}

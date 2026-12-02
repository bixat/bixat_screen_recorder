import 'dart:typed_data';

/// Which audio to record alongside the video.
///
/// Not every platform supports every source; check
/// [BixatScreenRecorder.supportedAudioSources] before offering a choice.
enum AudioSource {
  /// Video only.
  none,

  /// The device microphone.
  microphone,

  /// What the device is playing.
  /// * macOS 13+: everything the system plays.
  /// * iOS: your app's own audio (ReplayKit in-app capture).
  /// * Web: the page's own audio attached with
  ///   [BixatScreenRecorder.attachWebAudio] (every browser), plus the shared
  ///   tab/system audio if the user ticks "share audio" (Chromium only).
  system,

  /// Microphone and system audio mixed into a single track.
  both;

  bool get includesMicrophone => this == microphone || this == both;
  bool get includesSystem => this == system || this == both;
}

/// Options for a screen recording.
class RecordingOptions {
  const RecordingOptions({
    this.fps = 30,
    this.maxResolution = 1080,
    this.bitrateKbps,
    this.showCursor = true,
    this.audio = AudioSource.none,
    this.displayId,
    this.outputPath,
  });

  /// Target frame rate. Desktop only emits frames when the screen changes.
  final int fps;

  /// Downscale so the shorter side is at most this many pixels
  /// (1080 = 1080p). `null` keeps the native resolution.
  /// Ignored on web, where the browser picks the resolution.
  final int? maxResolution;

  /// Video bitrate. `null` picks one from resolution and fps.
  final int? bitrateKbps;

  /// Draw the mouse cursor (desktop and web).
  final bool showCursor;

  /// Audio to record. [BixatScreenRecorder.start] throws `unsupported` if
  /// the platform can't record this source.
  /// On Android the microphone needs RECORD_AUDIO in the app manifest; on iOS
  /// it needs NSMicrophoneUsageDescription in Info.plist.
  final AudioSource audio;

  /// Display to capture (desktop only). See [BixatScreenRecorder.getDisplays].
  final int? displayId;

  /// Where to write the `.mp4`. Defaults to a temp/cache file.
  /// Ignored on web.
  final String? outputPath;

  Map<String, Object?> toMap() => {
        'fps': fps,
        'maxResolution': maxResolution,
        'bitrateKbps': bitrateKbps,
        'showCursor': showCursor,
        'displayId': displayId,
        'audio': audio.name,
        'outputPath': outputPath,
      };
}

/// A finished recording.
class RecordedVideo {
  const RecordedVideo({
    required this.mimeType,
    required this.duration,
    this.path,
    this.url,
    this.bytes,
    this.width,
    this.height,
    this.hasAudio = false,
  });

  /// File path on desktop and mobile. `null` on web.
  final String? path;

  /// Web only: a `blob:` URL you can play or download. Revoke it with
  /// [BixatScreenRecorder.disposeVideo] when you are done.
  final String? url;

  /// Web only: the encoded video bytes.
  final Uint8List? bytes;

  /// `video/mp4` everywhere except browsers that can only record WebM.
  final String mimeType;
  final Duration duration;
  final int? width;
  final int? height;

  /// Whether the file contains an audio track. Can be false even when audio
  /// was requested, e.g. on web when the user didn't tick "share audio".
  final bool hasAudio;

  /// Suggested file extension (`mp4` or `webm`).
  String get extension => mimeType.contains('webm') ? 'webm' : 'mp4';

  @override
  String toString() =>
      'RecordedVideo(${path ?? url}, $mimeType, $duration, ${width}x$height, '
      'audio: $hasAudio)';
}

/// A display that can be recorded (desktop).
class RecorderDisplay {
  const RecorderDisplay({required this.id, required this.title});
  final int id;
  final String title;

  @override
  String toString() => 'RecorderDisplay($id, $title)';
}

class ScreenRecorderException implements Exception {
  ScreenRecorderException(this.code, this.message);

  /// One of: `unsupported`, `permission_denied`, `already_recording`,
  /// `not_recording`, `cancelled`, `failed`.
  final String code;
  final String message;

  @override
  String toString() => 'ScreenRecorderException($code): $message';
}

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
    this.onlyThisApp = false,
    this.excludeThisApp = false,
    this.onWebChunk,
    this.keepWebChunks = true,
    this.webChunkInterval = const Duration(seconds: 1),
    this.webDisplayAudio = true,
    this.onWebEnded,
    this.cursorTrackPath,
    this.captureKeys = false,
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

  /// **macOS only** (ignored elsewhere): record only this app's windows and
  /// this app's sound, instead of the whole display and all system audio.
  /// Other apps' windows, notifications and sounds stay out of the video; the
  /// rest of the screen is black.
  ///
  /// * If the app has no window on [displayId], the display holding its
  ///   largest window is recorded instead.
  /// * With [AudioSource.system] / [AudioSource.both], "system" means this
  ///   app's audio output only. See the README for audio played through
  ///   voice-processing I/O (WebRTC/Agora calls).
  final bool onlyThisApp;

  /// **macOS and Windows** (ignored elsewhere): excludes this app's windows
  /// from the capture, e.g. a countdown or stop-control overlay; on macOS
  /// also this app's audio. Ignored when [onlyThisApp] is true. If this app
  /// has no window yet, the whole display is captured as usual.
  ///
  /// Linux: ignored, X11 can't leave a window out of a screen capture (hide
  /// your overlay windows instead) and the Wayland portal shows its own
  /// picker.
  final bool excludeThisApp;

  /// **Web only** (ignored elsewhere): receives the recording in pieces
  /// while it records, e.g. to upload it as it goes.
  ///
  /// Called once per `MediaRecorder` chunk, in order, with that chunk's
  /// bytes. Concatenating every chunk gives a playable file of type
  /// [BixatScreenRecorder.webMimeType] (MP4 or WebM, depending on the
  /// browser). [BixatScreenRecorder.stop] completes only after the last
  /// chunk has been passed here. Errors thrown by the callback are reported
  /// to the zone and don't stop the recording.
  final void Function(Uint8List bytes)? onWebChunk;

  /// **Web only**: keep the chunks so [BixatScreenRecorder.stop] returns the
  /// whole video in [RecordedVideo.bytes] and [RecordedVideo.url].
  ///
  /// Set to false together with [onWebChunk] for long recordings: nothing is
  /// kept in the tab, so memory stays flat, and the returned [RecordedVideo]
  /// has no `bytes`/`url` (only `mimeType`, `duration`, size and `hasAudio`).
  final bool keepWebChunks;

  /// **Web only**: how often `MediaRecorder` emits a chunk (its timeslice).
  /// Browsers treat it as a minimum; chunks may come less often.
  final Duration webChunkInterval;

  /// **Web only**: with [AudioSource.system] / [AudioSource.both], ask the
  /// browser to share the tab/system audio too (Chromium only). Set `false`
  /// to skip it, e.g. when you mix the page's sound yourself with
  /// `attachWebAudio`, so voices aren't doubled. Attached page audio still
  /// records under `system` / `both`.
  final bool webDisplayAudio;

  /// **Web only**: called when the browser ends the capture itself (the
  /// user pressed the browser's own "Stop sharing", or closed the shared
  /// window). The recorder has already stopped its `MediaRecorder`; call
  /// [BixatScreenRecorder.stop] as usual to finish. Not called when the
  /// app stops the recording.
  final void Function()? onWebEnded;

  /// **Desktop only** (macOS, Windows, Linux; ignored elsewhere): where to
  /// write the cursor track while recording, one JSON object per line:
  /// `{"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}`. `t` is seconds
  /// since the video's first frame (earlier events are dropped); `x`/`y`
  /// are normalized to the recorded display (top-left origin, may fall
  /// outside 0–1); all three have 6 decimals. `k` is the cursor shape
  /// (`arrow`, `pointingHand`, `iBeam`, `crosshair`, `resizeLeftRight`,
  /// `resizeUpDown`, `closedHand`). Samples come at 120 Hz. Clicks are
  /// `{"t":…,"x":…,"y":…,"b":0}` (0 left, 1 right, 2 middle; not on
  /// Wayland). On Wayland, when the cursor ends up drawn into the video
  /// ([RecordedVideo.cursorEmbedded]), the file has no samples.
  final String? cursorTrackPath;

  /// **Desktop only** (needs [cursorTrackPath]): also write keyboard
  /// shortcuts into the cursor track:
  /// `{"t":1.000000,"key":"K","mods":["cmd","shift"]}`. Mods are ordered
  /// `ctrl, alt, shift, cmd` (cmd is Command on macOS, Win/Super elsewhere).
  /// Keys are `A`–`Z`, `0`–`9`, `Esc`, `Enter`, `Tab`, `Space`, `Backspace`,
  /// `Delete`, `Up`, `Down`, `Left`, `Right`, `F1`–`F24`, or the base
  /// character of a punctuation key.
  ///
  /// **Privacy:** only a press with Ctrl, Alt or Cmd/Win held, or Esc or
  /// F1–F24, is written. Typed characters, Shift-only characters and Enter,
  /// Tab, arrows and Backspace alone are dropped in the OS hook, before
  /// anything is queued, so a password is never recorded. Time paused is
  /// left out like the rest of the track.
  ///
  /// macOS needs the Input Monitoring permission
  /// ([BixatScreenRecorder.requestInputMonitoringPermission]); without it
  /// no keys are written. Ignored on Wayland.
  final bool captureKeys;

  Map<String, Object?> toMap() => {
        'fps': fps,
        'maxResolution': maxResolution,
        'bitrateKbps': bitrateKbps,
        'showCursor': showCursor,
        'displayId': displayId,
        'audio': audio.name,
        'outputPath': outputPath,
        'onlyThisApp': onlyThisApp,
        'excludeThisApp': excludeThisApp,
        'cursorTrackPath': cursorTrackPath,
        'captureKeys': captureKeys,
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
    this.firstFrameHostTime,
    this.cursorEmbedded = false,
  });

  /// File path on desktop and mobile. `null` on web.
  final String? path;

  /// Web only: a `blob:` URL you can play or download. Revoke it with
  /// [BixatScreenRecorder.disposeVideo] when you are done. `null` when
  /// [RecordingOptions.keepWebChunks] is false.
  final String? url;

  /// Web only: the encoded video bytes. `null` when
  /// [RecordingOptions.keepWebChunks] is false.
  final Uint8List? bytes;

  /// `video/mp4` everywhere except browsers that can only record WebM.
  final String mimeType;
  final Duration duration;
  final int? width;
  final int? height;

  /// Whether the file contains an audio track. Can be false even when audio
  /// was requested, e.g. on web when the user didn't tick "share audio".
  final bool hasAudio;

  /// **Desktop only** (`null` on mobile and web): when the video's first
  /// frame was captured, in seconds on the platform's monotonic host clock:
  /// macOS `mach_absolute_time` (same as `CACurrentMediaTime()`), Windows
  /// `QueryPerformanceCounter`, Linux `CLOCK_MONOTONIC`. Video time 0 is
  /// this moment, so subtracting it lines up events you timestamped on that
  /// clock (cursor, clicks, keys) with the video.
  final double? firstFrameHostTime;

  /// **Desktop only** (false elsewhere): the cursor is drawn into the
  /// video, i.e. [RecordingOptions.showCursor] was set, or on Wayland the
  /// system can't send the cursor separately (the cursor track then has no
  /// samples).
  final bool cursorEmbedded;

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
  /// `not_recording`, `cancelled`, `encoder_missing` (Linux: a GStreamer
  /// plugin is not installed; the message names the package), `failed`.
  final String code;
  final String message;

  @override
  String toString() => 'ScreenRecorderException($code): $message';
}

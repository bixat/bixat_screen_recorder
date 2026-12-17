import 'dart:async';
import 'dart:js_interop';
import 'dart:js_interop_unsafe';
import 'dart:typed_data';

import 'package:web/web.dart' as web;

import '../models.dart';
import 'chunk_queue.dart';
import 'recorder_platform.dart';
import 'web_page_audio.dart';

RecorderPlatform createRecorderPlatform() => WebRecorder();

/// Browser: `getDisplayMedia` + `MediaRecorder`.
///
/// Audio: the display stream can carry tab/system audio (Chromium only) and
/// the mic comes from `getUserMedia`. MediaRecorder records only one audio
/// track, so when both are present they're mixed with Web Audio.
class WebRecorder extends RecorderPlatform {
  web.MediaStream? _display;
  web.MediaStream? _mic;
  web.MediaStreamAudioDestinationNode? _mixDest;
  final List<web.AudioNode> _mixNodes = [];
  web.MediaStream? _recorded;
  web.MediaRecorder? _recorder;
  final List<web.Blob> _chunks = [];
  bool _keepChunks = true;
  ChunkQueue? _queue;
  Completer<void>? _stopped;
  /// Runs only while recording (not paused): the recording's duration.
  final Stopwatch _clock = Stopwatch();
  String _mimeType = 'video/webm';
  String? _publicMime;

  @override
  String? get webMimeType => _publicMime;

  static const _candidates = [
    'video/mp4;codecs=avc1.42E01E,mp4a.40.2',
    'video/mp4;codecs=avc1',
    'video/mp4',
    'video/webm;codecs=vp9,opus',
    'video/webm;codecs=vp8,opus',
    'video/webm',
  ];

  /// Desktop Chrome/Edge/Firefox, and Safari 14.1+ (MediaRecorder). Mobile
  /// browsers have no `getDisplayMedia`.
  static bool get _supported =>
      web.window.navigator.has('mediaDevices') &&
      _devices.has('getDisplayMedia') &&
      web.window.has('MediaRecorder') &&
      web.window.isSecureContext;

  static web.MediaDevices get _devices => web.window.navigator.mediaDevices;

  @override
  Future<bool> isSupported() async => _supported;

  /// Browsers ask for consent on every [start]; nothing to pre-request.
  @override
  Future<bool> hasPermission() async => true;

  @override
  Future<bool> requestPermission() async => true;

  @override
  Future<List<RecorderDisplay>> getDisplays() async => const [];

  /// Only Chromium browsers return audio from `getDisplayMedia` (tab audio
  /// everywhere, whole-system audio on Windows/ChromeOS). Safari and Firefox
  /// never do.
  static bool get _displayAudioSupported {
    final ua = web.window.navigator.userAgent;
    return (ua.contains('Chrome/') || ua.contains('Chromium/')) &&
        !ua.contains('Firefox/');
  }

  @override
  Future<Set<AudioSource>> supportedAudioSources() async =>
      supportedAudioSourcesSync();

  /// `system` is offered in every browser: it records the shared tab/system
  /// audio where the browser provides it (Chromium) plus the page's own audio
  /// from [attachAudio]. Check `RecordedVideo.hasAudio` afterwards.
  @override
  Set<AudioSource> supportedAudioSourcesSync() {
    if (!_supported) return const {AudioSource.none};
    final mic = _devices.has('getUserMedia');
    final system = _displayAudioSupported || WebPageAudio.available;
    return {
      AudioSource.none,
      if (mic) AudioSource.microphone,
      if (system) AudioSource.system,
      if (mic && system) AudioSource.both,
    };
  }

  @override
  bool attachAudio(Object source) {
    if (!WebPageAudio.available) return false;
    return WebPageAudio.instance.attach(source as JSObject);
  }

  @override
  void detachAudio(Object source) =>
      WebPageAudio.existing?.detach(source as JSObject);

  @override
  int attachPageMedia() =>
      WebPageAudio.available ? WebPageAudio.instance.attachAllInDocument() : 0;

  @override
  Future<void> start(RecordingOptions options) async {
    if (_recorder != null) {
      throw ScreenRecorderException(
          'already_recording', 'A recording is already in progress');
    }
    // Everything up to getDisplayMedia() must stay synchronous: Safari only
    // shows the picker during the user's click (transient activation).
    if (!_supported) {
      throw ScreenRecorderException('unsupported',
          'This browser cannot record the screen (needs HTTPS and a desktop browser).');
    }
    final audio = options.audio;

    // Mixing happens in the shared page AudioContext. Resume it now, inside
    // the click: a suspended context records silence.
    final page = audio != AudioSource.none && WebPageAudio.available
        ? WebPageAudio.instance
        : null;
    page?.resume();

    // 1. Screen (+ optional tab/system audio).
    final wantDisplayAudio = audio.includesSystem &&
        _displayAudioSupported &&
        options.webDisplayAudio;
    final web.MediaStream display;
    try {
      display = await _devices
          .getDisplayMedia({
            'video': {
              'frameRate': options.fps,
              'cursor': options.showCursor ? 'always' : 'never',
            },
            // Only Chromium can share audio. Asking elsewhere is pointless,
            // and some browsers reject the whole request.
            'audio': wantDisplayAudio,
            if (wantDisplayAudio)
              'systemAudio': 'include',
          }.jsify() as web.DisplayMediaStreamOptions)
          .toDart;
    } catch (e) {
      // NotAllowedError when the user closes the picker (or, on Safari, when
      // start() wasn't called from a click).
      throw ScreenRecorderException('cancelled', e.toString());
    }

    // 2. Microphone.
    web.MediaStream? mic;
    if (audio.includesMicrophone) {
      try {
        mic = await _devices
            .getUserMedia(web.MediaStreamConstraints(
              audio: {'echoCancellation': true, 'noiseSuppression': true}.jsify()!,
            ))
            .toDart;
      } catch (e) {
        _stopTracks(display);
        throw ScreenRecorderException('permission_denied', 'Microphone: $e');
      }
    }

    // 3. One video track + at most one audio track. MediaRecorder records a
    // single audio track, so several sources are mixed with Web Audio.
    final video = display.getVideoTracks().toDart;
    final audioTracks = <web.MediaStreamTrack>[
      ...display.getAudioTracks().toDart,
      ...?mic?.getAudioTracks().toDart,
    ];
    final withPage = audio.includesSystem && (page?.hasSources ?? false);
    final tracks = <web.MediaStreamTrack>[...video];
    web.MediaStreamAudioDestinationNode? mixDest;
    if (!withPage && audioTracks.length == 1) {
      tracks.add(audioTracks.single);
    } else if (page != null && (withPage || audioTracks.length > 1)) {
      final dest = page.ctx.createMediaStreamDestination();
      for (final t in audioTracks) {
        final node = page.ctx.createMediaStreamSource(web.MediaStream([t].toJS));
        node.connect(dest);
        _mixNodes.add(node);
      }
      if (withPage) page.connectTo(dest);
      tracks.addAll(dest.stream.getAudioTracks().toDart);
      mixDest = dest;
    }
    final recorded = web.MediaStream(tracks.toJS);

    // 4. Recorder.
    _mimeType = _candidates.firstWhere(
      (t) => web.MediaRecorder.isTypeSupported(t),
      orElse: () => '',
    );
    final recorderOptions = web.MediaRecorderOptions(mimeType: _mimeType);
    if (options.bitrateKbps != null) {
      recorderOptions.videoBitsPerSecond = options.bitrateKbps! * 1000;
    }
    final recorder = web.MediaRecorder(recorded, recorderOptions);
    if (_mimeType.isEmpty) _mimeType = recorder.mimeType;
    _chunks.clear();
    _stopped = Completer<void>();
    _publicMime = _mimeType.split(';').first;
    _keepChunks = options.keepWebChunks;
    final onChunk = options.onWebChunk;
    final queue = onChunk == null ? null : ChunkQueue(onChunk);
    _queue = queue;

    recorder.ondataavailable = ((web.BlobEvent e) {
      final data = e.data;
      if (data.size == 0) return;
      if (_keepChunks) _chunks.add(data);
      // Starts reading now; the queue hands chunks over in order.
      queue?.add(data
          .arrayBuffer()
          .toDart
          .then((b) => Uint8List.view(b.toDart)));
    }).toJS;
    recorder.onstop = ((web.Event _) {
      if (!(_stopped?.isCompleted ?? true)) _stopped!.complete();
    }).toJS;

    // The user can end sharing from the browser's own UI; finish cleanly
    // and tell the app (only once, and not after the app's own stop()).
    final onEnded = options.onWebEnded;
    for (final track in video) {
      track.addEventListener(
          'ended',
          ((web.Event _) {
            if (recorder.state == 'inactive') return;
            _clock.stop();
            recorder.stop();
            if (onEnded != null) scheduleMicrotask(onEnded);
          }).toJS);
    }

    _display = display;
    _mic = mic;
    _mixDest = mixDest;
    _recorded = recorded;
    _recorder = recorder;
    _clock
      ..reset()
      ..start();
    recorder.start(
        options.webChunkInterval.inMilliseconds.clamp(1, 1 << 31)); // timeslice
  }

  /// `MediaRecorder.pause()`: the browser leaves the paused time out of the
  /// file, and chunks stop until [resume].
  @override
  Future<void> pause() async {
    final recorder = _recorder;
    if (recorder == null) {
      throw ScreenRecorderException('not_recording', 'No recording in progress');
    }
    if (recorder.state != 'recording') return;
    recorder.pause();
    _clock.stop();
  }

  @override
  Future<void> resume() async {
    final recorder = _recorder;
    if (recorder == null) {
      throw ScreenRecorderException('not_recording', 'No recording in progress');
    }
    if (recorder.state != 'paused') return;
    recorder.resume();
    _clock.start();
  }

  @override
  Future<RecordedVideo> stop() async {
    final recorder = _recorder;
    final recorded = _recorded;
    if (recorder == null || recorded == null) {
      throw ScreenRecorderException('not_recording', 'No recording in progress');
    }
    _clock.stop();
    if (recorder.state != 'inactive') recorder.stop();
    // The last `dataavailable` fires before `stop`, so by now every chunk
    // is queued; wait until the callback has seen all of them.
    await _stopped!.future;
    await _queue?.drain();

    final settings = recorded.getVideoTracks().toDart.firstOrNull?.getSettings();
    final hasAudio = recorded.getAudioTracks().length > 0;
    _stopTracks(recorded);
    _stopTracks(_display);
    _stopTracks(_mic);
    for (final n in _mixNodes) {
      n.disconnect();
    }
    _mixNodes.clear();
    if (_mixDest != null) WebPageAudio.existing?.disconnectFrom(_mixDest!);

    final duration = _clock.elapsed;
    final mime = _mimeType.split(';').first;
    web.Blob? blob;
    Uint8List? bytes;
    if (_keepChunks) {
      blob = web.Blob(_chunks.toJS, web.BlobPropertyBag(type: mime));
      bytes = (await blob.arrayBuffer().toDart).toDart.asUint8List();
    }

    _queue = null;
    _recorder = null;
    _recorded = null;
    _display = null;
    _mic = null;
    _mixDest = null;
    _chunks.clear();

    return RecordedVideo(
      url: blob == null ? null : web.URL.createObjectURL(blob),
      bytes: bytes,
      mimeType: mime,
      duration: duration,
      width: settings?.width,
      height: settings?.height,
      hasAudio: hasAudio,
    );
  }

  static void _stopTracks(web.MediaStream? stream) {
    if (stream == null) return;
    for (final t in stream.getTracks().toDart) {
      t.stop();
    }
  }

  @override
  Future<void> disposeVideo(RecordedVideo video) async {
    if (video.url != null) web.URL.revokeObjectURL(video.url!);
  }
}

import 'dart:async';

import 'package:bixat_screen_recorder/bixat_screen_recorder.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';

import 'test_tone.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  MediaKit.ensureInitialized();
  runApp(const MaterialApp(home: RecorderPage()));
}

class RecorderPage extends StatefulWidget {
  const RecorderPage({super.key});

  @override
  State<RecorderPage> createState() => _RecorderPageState();
}

class _RecorderPageState extends State<RecorderPage> {
  late final Player _player = Player();
  late final VideoController _video = VideoController(_player);

  bool? _supported;
  List<RecorderDisplay> _displays = const [];
  int? _displayId;
  int _fps = 30;
  Set<AudioSource> _audioSources = const {AudioSource.none};
  AudioSource _audio = AudioSource.none;

  /// Web: receive the recording in pieces (as an uploader would) instead of
  /// keeping it in the tab.
  bool _streamChunks = false;
  int _chunkCount = 0;
  int _chunkBytes = 0;

  /// macOS: record only this app's windows and sound.
  bool _onlyThisApp = false;
  static bool get _isMacOS =>
      !kIsWeb && defaultTargetPlatform == TargetPlatform.macOS;

  static bool get _isLinux =>
      !kIsWeb && defaultTargetPlatform == TargetPlatform.linux;

  bool _busy = false;
  bool _recording = false;
  bool _paused = false;
  Duration _elapsed = Duration.zero;
  Timer? _ticker;
  /// Recorded time: stopped while paused, like the video.
  final Stopwatch _clock = Stopwatch();
  RecordedVideo? _last;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final supported = await BixatScreenRecorder.isSupported();
    final displays = await BixatScreenRecorder.getDisplays();
    final audioSources = await BixatScreenRecorder.supportedAudioSources();
    setState(() {
      _audioSources = audioSources;
      _supported = supported;
      _displays = displays;
      _displayId = displays.isEmpty ? null : displays.first.id;
    });
  }

  Future<void> _start() async {
    setState(() {
      _busy = true;
      _error = null;
      _chunkCount = 0;
      _chunkBytes = 0;
    });
    try {
      await BixatScreenRecorder.start(RecordingOptions(
        fps: _fps,
        displayId: _displayId,
        audio: _audio,
        onlyThisApp: _onlyThisApp,
        // An uploader would send each piece to storage here.
        onWebChunk: _streamChunks
            ? (bytes) => setState(() {
                  _chunkCount++;
                  _chunkBytes += bytes.length;
                })
            : null,
        keepWebChunks: !_streamChunks,
      ));
      _clock
        ..reset()
        ..start();
      _ticker = Timer.periodic(const Duration(milliseconds: 250), (_) {
        setState(() => _elapsed = _clock.elapsed);
      });
      setState(() {
        _recording = true;
        _paused = false;
      });
    } on ScreenRecorderException catch (e) {
      setState(() => _error = '${e.code}: ${e.message}');
    } finally {
      setState(() => _busy = false);
    }
  }

  Future<void> _togglePause() async {
    setState(() => _busy = true);
    try {
      if (_paused) {
        await BixatScreenRecorder.resume();
        _clock.start();
      } else {
        await BixatScreenRecorder.pause();
        _clock.stop();
      }
      setState(() => _paused = BixatScreenRecorder.isPaused);
    } on ScreenRecorderException catch (e) {
      setState(() => _error = '${e.code}: ${e.message}');
    } finally {
      setState(() => _busy = false);
    }
  }

  Future<void> _stop() async {
    _ticker?.cancel();
    _clock.stop();
    setState(() => _busy = true);
    try {
      final previous = _last;
      final video = await BixatScreenRecorder.stop();
      if (previous != null) await BixatScreenRecorder.disposeVideo(previous);
      setState(() => _last = video);
      final source = video.url ?? video.path;
      if (source != null) await _player.open(Media(source), play: false);
    } on ScreenRecorderException catch (e) {
      setState(() => _error = '${e.code}: ${e.message}');
    } finally {
      setState(() {
        _busy = false;
        _recording = false;
        _paused = false;
        _elapsed = Duration.zero;
      });
    }
  }

  @override
  void dispose() {
    _ticker?.cancel();
    _player.dispose();
    super.dispose();
  }

  String _fmt(Duration d) => '${d.inMinutes.toString().padLeft(2, '0')}:'
      '${(d.inSeconds % 60).toString().padLeft(2, '0')}';

  @override
  Widget build(BuildContext context) {
    final last = _last;
    return Scaffold(
      appBar: AppBar(title: const Text('Bixat Screen Recorder')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text('Platform: ${kIsWeb ? 'web' : defaultTargetPlatform.name}'
              ' · supported: ${_supported ?? '…'}'),
          if (_isLinux)
            const Padding(
              padding: EdgeInsets.only(top: 8),
              child: Text(
                'On Wayland the system asks which screen to share, and the '
                'cursor comes from the capture stream: zooms follow cursor '
                'pauses, not clicks. On X11 hide this window before '
                'recording (it cannot be left out of the capture).',
                style: TextStyle(fontStyle: FontStyle.italic),
              ),
            ),
          const SizedBox(height: 12),
          if (_displays.isNotEmpty)
            DropdownButtonFormField<int>(
              initialValue: _displayId,
              decoration: const InputDecoration(labelText: 'Display'),
              items: [
                for (final d in _displays)
                  DropdownMenuItem(value: d.id, child: Text(d.title)),
              ],
              onChanged:
                  _recording ? null : (v) => setState(() => _displayId = v),
            ),
          Row(
            children: [
              const Text('FPS'),
              Expanded(
                child: Slider(
                  value: _fps.toDouble(),
                  min: 10,
                  max: 60,
                  divisions: 5,
                  label: '$_fps',
                  onChanged: _recording
                      ? null
                      : (v) => setState(() => _fps = v.round()),
                ),
              ),
              Text('$_fps'),
            ],
          ),
          DropdownButtonFormField<AudioSource>(
            initialValue: _audio,
            decoration: const InputDecoration(labelText: 'Audio'),
            items: [
              for (final a in AudioSource.values)
                if (_audioSources.contains(a))
                  DropdownMenuItem(value: a, child: Text(a.name)),
            ],
            onChanged: _recording || _audioSources.length < 2
                ? null
                : (v) => setState(() => _audio = v ?? AudioSource.none),
          ),
          if (kIsWeb)
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Stream chunks while recording'),
              subtitle: Text(_streamChunks
                  ? 'chunks: $_chunkCount · ${(_chunkBytes / 1024).round()} KB'
                      '${BixatScreenRecorder.webMimeType != null && (_recording || _chunkCount > 0) ? ' · ${BixatScreenRecorder.webMimeType}' : ''}'
                      ' (not kept in memory)'
                  : 'off: the whole video is kept and returned at stop'),
              value: _streamChunks,
              onChanged:
                  _recording ? null : (v) => setState(() => _streamChunks = v),
            ),
          if (_isMacOS)
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Only this app'),
              subtitle: const Text(
                  "Record this app's windows and sound only; the rest is black"),
              value: _onlyThisApp,
              onChanged:
                  _recording ? null : (v) => setState(() => _onlyThisApp = v),
            ),
          if (TestTone.available)
            OutlinedButton.icon(
              onPressed: () async {
                await TestTone.toggle();
                setState(() {});
              },
              icon: Icon(TestTone.playing ? Icons.volume_off : Icons.volume_up),
              label: Text(TestTone.playing
                  ? 'Stop test tone'
                  : 'Play test tone (recorded with audio: system)'),
            ),
          const SizedBox(height: 12),
          FilledButton.icon(
            onPressed: _busy || _supported != true
                ? null
                : (_recording ? _stop : _start),
            icon: Icon(_recording ? Icons.stop : Icons.fiber_manual_record),
            label: Text(
                _recording ? 'Stop  ${_fmt(_elapsed)}' : 'Start recording'),
            style: FilledButton.styleFrom(
              backgroundColor: _recording ? Colors.red : null,
            ),
          ),
          if (_recording) ...[
            const SizedBox(height: 8),
            OutlinedButton.icon(
              onPressed: _busy ? null : _togglePause,
              icon: Icon(_paused ? Icons.play_arrow : Icons.pause),
              label: Text(_paused ? 'Resume' : 'Pause'),
            ),
          ],
          if (_error != null) ...[
            const SizedBox(height: 12),
            Text(_error!, style: const TextStyle(color: Colors.red)),
          ],
          if (last != null) ...[
            const SizedBox(height: 24),
            SelectableText(
              '${last.path ?? last.url ?? 'streamed in $_chunkCount chunks (${(_chunkBytes / 1024).round()} KB), nothing kept'}\n'
              '${last.mimeType} · ${last.width}x${last.height} · '
              '${_fmt(last.duration)} · audio: ${last.hasAudio ? 'yes' : 'no'}'
              '${last.bytes != null ? ' · ${(last.bytes!.length / 1024).round()} KB' : ''}',
            ),
            if (last.cursorEmbedded && !kIsWeb)
              const Padding(
                padding: EdgeInsets.only(top: 8),
                child: Text(
                  'The cursor is filmed into this video, so its cursor track '
                  'has no samples and a zoom editor can only follow pauses. '
                  'This is how Wayland recordings work when the compositor '
                  'sends no separate cursor data.',
                  style: TextStyle(fontStyle: FontStyle.italic),
                ),
              ),
            const SizedBox(height: 12),
            if (last.path != null || last.url != null)
              AspectRatio(
                aspectRatio: (last.width ?? 16) / (last.height ?? 9),
                child: Video(controller: _video),
              ),
          ],
        ],
      ),
    );
  }
}

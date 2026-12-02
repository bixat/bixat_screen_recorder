import 'dart:io';

import 'create_stub.dart' as stub;
import 'recorder_channel.dart';
import 'recorder_platform.dart';

RecorderPlatform createRecorderPlatform() {
  if (Platform.isAndroid || Platform.isIOS || Platform.isMacOS) {
    return ChannelRecorder();
  }
  // Windows/Linux: the Rust backend (recorder_desktop.dart) isn't shipped in
  // this release because it doesn't build there yet, so these report
  // unsupported instead of failing to load a native library.
  return stub.createRecorderPlatform();
}

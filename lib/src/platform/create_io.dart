import 'dart:io';

import 'create_stub.dart' as stub;
import 'recorder_channel.dart';
import 'recorder_desktop.dart';
import 'recorder_platform.dart';

RecorderPlatform createRecorderPlatform() {
  if (Platform.isAndroid || Platform.isIOS || Platform.isMacOS) {
    return ChannelRecorder();
  }
  if (Platform.isWindows || Platform.isLinux) {
    return DesktopRecorder();
  }
  return stub.createRecorderPlatform();
}

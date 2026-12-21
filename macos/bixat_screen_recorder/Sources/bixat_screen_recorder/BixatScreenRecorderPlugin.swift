import Cocoa
import CoreGraphics
import FlutterMacOS

public class BixatScreenRecorderPlugin: NSObject, FlutterPlugin {
    private let recorder = MacScreenRecorder()

    public static func register(with registrar: FlutterPluginRegistrar) {
        let channel = FlutterMethodChannel(
            name: "bixat_screen_recorder", binaryMessenger: registrar.messenger)
        registrar.addMethodCallDelegate(BixatScreenRecorderPlugin(), channel: channel)
    }

    public func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
        switch call.method {
        case "isSupported":
            result(true)  // the plugin requires macOS 12.3+
        case "hasPermission":
            result(CGPreflightScreenCaptureAccess())
        case "requestPermission":
            // Shows the system prompt the first time; macOS usually needs an
            // app restart before the grant takes effect.
            result(CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess())
        case "hasInputMonitoringPermission":
            result(CGPreflightListenEventAccess())
        case "requestInputMonitoringPermission":
            // Shows the system prompt the first time; the grant may need an
            // app restart to take effect.
            result(CGPreflightListenEventAccess() || CGRequestListenEventAccess())
        case "supportedAudioSources":
            result(MacScreenRecorder.supportedAudioSources)
        case "getDisplays":
            MacScreenRecorder.displays { list, error in
                if let error = error {
                    result(FlutterError(
                        code: "failed", message: error.localizedDescription, details: nil))
                } else {
                    result(list)
                }
            }
        case "start":
            let args = call.arguments as? [String: Any] ?? [:]
            recorder.start(MacRecordingOptions(args)) { error in
                result(error.map { FlutterError(code: $0.code, message: $0.message, details: nil) })
            }
        case "pause":
            result(recorder.pause().map {
                FlutterError(code: $0.code, message: $0.message, details: nil)
            })
        case "resume":
            result(recorder.resume().map {
                FlutterError(code: $0.code, message: $0.message, details: nil)
            })
        case "stop":
            recorder.stop { outcome in
                switch outcome {
                case .success(let info):
                    result(info)
                case .failure(let e):
                    result(FlutterError(code: e.code, message: e.message, details: nil))
                }
            }
        default:
            result(FlutterMethodNotImplemented)
        }
    }
}

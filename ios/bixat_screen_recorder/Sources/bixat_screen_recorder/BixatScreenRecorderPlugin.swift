import AVFoundation
import Flutter
import ReplayKit
import UIKit

public class BixatScreenRecorderPlugin: NSObject, FlutterPlugin {
    private let recorder = InAppScreenRecorder()

    public static func register(with registrar: FlutterPluginRegistrar) {
        let channel = FlutterMethodChannel(
            name: "bixat_screen_recorder", binaryMessenger: registrar.messenger())
        registrar.addMethodCallDelegate(BixatScreenRecorderPlugin(), channel: channel)
    }

    public func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
        switch call.method {
        case "isSupported":
            result(RPScreenRecorder.shared().isAvailable)
        case "hasPermission":
            result(AVAudioSession.sharedInstance().recordPermission == .granted)
        case "supportedAudioSources":
            result(["none", "microphone", "system", "both"])
        case "getDisplays":
            result([])
        case "requestPermission":
            AVAudioSession.sharedInstance().requestRecordPermission { granted in
                DispatchQueue.main.async { result(granted) }
            }
        case "start":
            let args = call.arguments as? [String: Any] ?? [:]
            recorder.start(options: RecorderOptions(args)) { error in result(error) }
        case "pause":
            result(recorder.setPaused(true))
        case "resume":
            result(recorder.setPaused(false))
        case "stop":
            recorder.stop { info, error in result(error ?? info) }
        default:
            result(FlutterMethodNotImplemented)
        }
    }
}

struct RecorderOptions {
    let fps: Int
    let maxResolution: Int?
    let bitrateKbps: Int?
    let outputPath: String?
    let microphone: Bool
    /// "system" on iOS = the app's own audio (ReplayKit in-app capture).
    let appAudio: Bool

    init(_ args: [String: Any]) {
        fps = min(max(args["fps"] as? Int ?? 30, 1), 120)
        maxResolution = args["maxResolution"] as? Int
        bitrateKbps = args["bitrateKbps"] as? Int
        outputPath = args["outputPath"] as? String
        let audio = args["audio"] as? String ?? "none"
        microphone = audio == "microphone" || audio == "both"
        appAudio = audio == "system" || audio == "both"
    }

    /// Both sources arrive as separate streams and get mixed after recording.
    var needsMix: Bool { microphone && appAudio }
}

/// Records the app's own screen (ReplayKit in-app capture) into an MP4.
/// System-wide capture on iOS requires a Broadcast Upload Extension, which
/// must live in the host app and cannot be shipped by a plugin.
final class InAppScreenRecorder {
    private let queue = DispatchQueue(label: "bixat.screen_recorder.writer")

    // Accessed only on `queue` once capture has started.
    private var writer: AVAssetWriter?
    private var videoInput: AVAssetWriterInput?
    private var micInput: AVAssetWriterInput?
    private var appAudioInput: AVAssetWriterInput?
    private var audioSamples = 0
    private var sessionStarted = false
    private var firstTime = CMTime.invalid
    private var lastTime = CMTime.invalid
    /// Latest end of an appended sample, as captured (before retiming).
    private var lastCapturedEnd = CMTime.invalid
    /// Set by `setPaused`; samples are dropped while true.
    private var pauseRequested = false
    /// The pauses on the samples' own clock: a pause starts where the last
    /// kept sample ended and ends at the first sample after resuming, so
    /// this doesn't depend on which clock ReplayKit stamps samples with.
    private var pauses = PauseTimeline()
    private var size = CGSize.zero
    private var options = RecorderOptions([:])
    private var url: URL?
    /// Where AVAssetWriter writes. Same as `url` unless audio must be mixed.
    private var writeURL: URL?

    private var isRecording = false  // main thread

    func start(options: RecorderOptions, completion: @escaping (FlutterError?) -> Void) {
        let rec = RPScreenRecorder.shared()
        guard rec.isAvailable else {
            return completion(FlutterError(
                code: "unsupported", message: "ReplayKit is not available", details: nil))
        }
        guard !isRecording, !rec.isRecording else {
            return completion(FlutterError(
                code: "already_recording", message: "A recording is already in progress",
                details: nil))
        }

        let url: URL
        if let path = options.outputPath {
            url = URL(fileURLWithPath: path)
        } else {
            url = FileManager.default.temporaryDirectory.appendingPathComponent(
                "bixat_recording_\(Int(Date().timeIntervalSince1970 * 1000)).mp4")
        }
        try? FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? FileManager.default.removeItem(at: url)

        // Crash safety: record a fragmented QuickTime movie (a fragment every
        // 10 s) straight to the output path, so if the app dies the file plays
        // up to the last fragment. stop() converts it to a regular MP4 in
        // place. (MP4 fragments with audio fail intermittently, -16341.)
        let writeURL = url

        let writer: AVAssetWriter
        do {
            writer = try AVAssetWriter(outputURL: writeURL, fileType: .mov)
            writer.movieFragmentInterval = CMTime(seconds: 10, preferredTimescale: 600)
        } catch {
            return completion(FlutterError(
                code: "failed", message: error.localizedDescription, details: nil))
        }

        queue.sync {
            self.reset()
            self.writer = writer
            self.options = options
            self.url = url
            self.writeURL = writeURL
        }

        rec.isMicrophoneEnabled = options.microphone
        isRecording = true
        rec.startCapture(
            handler: { [weak self] sample, type, error in
                guard let self = self, error == nil, CMSampleBufferDataIsReady(sample) else {
                    return
                }
                // Synchronous: ReplayKit reuses its buffer pool, so don't hold buffers.
                self.queue.sync { self.append(sample, type: type) }
            },
            completionHandler: { [weak self] error in
                DispatchQueue.main.async {
                    guard let self = self else { return }
                    if let error = error as NSError? {
                        self.isRecording = false
                        self.queue.sync { self.reset() }
                        try? FileManager.default.removeItem(at: writeURL)
                        let declined = error.domain == RPRecordingErrorDomain
                            && error.code == RPRecordingErrorCode.userDeclined.rawValue
                        completion(FlutterError(
                            code: declined ? "cancelled" : "failed",
                            message: error.localizedDescription, details: nil))
                    } else {
                        completion(nil)
                    }
                }
            })
    }

    func stop(completion: @escaping ([String: Any]?, FlutterError?) -> Void) {
        guard isRecording else {
            return completion(nil, FlutterError(
                code: "not_recording", message: "No recording in progress", details: nil))
        }
        isRecording = false
        RPScreenRecorder.shared().stopCapture { [weak self] _ in
            guard let self = self else { return }
            self.queue.async { self.finish(completion: completion) }
        }
    }

    /// Pauses or resumes the running recording. Nil on success.
    func setPaused(_ paused: Bool) -> FlutterError? {
        guard isRecording else {
            return FlutterError(
                code: "not_recording", message: "No recording in progress", details: nil)
        }
        queue.async { self.pauseRequested = paused }
        return nil
    }

    // MARK: - Writer (on `queue`)

    private func reset() {
        writer = nil
        videoInput = nil
        micInput = nil
        appAudioInput = nil
        audioSamples = 0
        sessionStarted = false
        firstTime = .invalid
        lastTime = .invalid
        lastCapturedEnd = .invalid
        pauseRequested = false
        pauses = PauseTimeline()
        size = .zero
    }

    /// `sample` moved back by the time paused, or nil to drop it (paused,
    /// or captured before the pause ended).
    private func unpaused(_ sample: CMSampleBuffer) -> (CMSampleBuffer, CMTime)? {
        let captured = CMSampleBufferGetPresentationTimeStamp(sample)
        if pauseRequested {
            if !pauses.isPaused {
                pauses.pause(
                    at: lastCapturedEnd.isValid ? CMTimeMaximum(captured, lastCapturedEnd) : captured)
            }
            return nil
        }
        if pauses.isPaused { pauses.resume(at: captured) }
        guard let pts = pauses.shifted(captured, since: firstTime),
            let moved = PauseTimeline.retime(sample, by: CMTimeSubtract(captured, pts))
        else { return nil }
        return (moved, pts)
    }

    private func noteCaptured(_ sample: CMSampleBuffer) {
        let pts = CMSampleBufferGetPresentationTimeStamp(sample)
        let d = CMSampleBufferGetDuration(sample)
        let end = d.isNumeric ? CMTimeAdd(pts, d) : pts
        if !lastCapturedEnd.isValid || end > lastCapturedEnd { lastCapturedEnd = end }
    }

    private func append(_ sample: CMSampleBuffer, type: RPSampleBufferType) {
        guard let writer = writer, writer.status != .failed else { return }
        let pts = CMSampleBufferGetPresentationTimeStamp(sample)

        // Paused before the first frame: wait for one after resuming.
        if !sessionStarted && pauseRequested { return }
        if type == .video, !sessionStarted {
            guard setupInputs(firstFrame: sample, writer: writer) else { return }
            guard writer.startWriting() else { return }
            writer.startSession(atSourceTime: pts)
            sessionStarted = true
            firstTime = pts
        }
        guard sessionStarted, let (moved, shifted) = unpaused(sample) else { return }

        switch type {
        case .video:
            if let input = videoInput, input.isReadyForMoreMediaData, input.append(moved) {
                lastTime = shifted
                noteCaptured(sample)
            }
        case .audioMic:
            if let input = micInput, input.isReadyForMoreMediaData, input.append(moved) {
                audioSamples += 1
                noteCaptured(sample)
            }
        case .audioApp:
            if let input = appAudioInput, input.isReadyForMoreMediaData, input.append(moved) {
                audioSamples += 1
                noteCaptured(sample)
            }
        @unknown default:
            break
        }
    }

    /// Inputs must all be added before `startWriting`, so this runs on the first video frame.
    private func setupInputs(firstFrame: CMSampleBuffer, writer: AVAssetWriter) -> Bool {
        guard let pixels = CMSampleBufferGetImageBuffer(firstFrame) else { return false }
        var w = Double(CVPixelBufferGetWidth(pixels))
        var h = Double(CVPixelBufferGetHeight(pixels))
        if let max = options.maxResolution, max >= 16 {
            let short = min(w, h)
            if short > Double(max) {
                w = w * Double(max) / short
                h = h * Double(max) / short
            }
        }
        let width = Int(w) / 2 * 2
        let height = Int(h) / 2 * 2
        size = CGSize(width: width, height: height)

        let bitrate = options.bitrateKbps.map { $0 * 1000 }
            ?? min(max(width * height * options.fps / 10, 1_000_000), 20_000_000)

        let video = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: width,
            AVVideoHeightKey: height,
            AVVideoScalingModeKey: AVVideoScalingModeResizeAspect,
            AVVideoCompressionPropertiesKey: [
                AVVideoAverageBitRateKey: bitrate,
                AVVideoExpectedSourceFrameRateKey: options.fps,
                AVVideoMaxKeyFrameIntervalKey: options.fps * 2,
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
            ],
        ])
        video.expectsMediaDataInRealTime = true
        guard writer.canAdd(video) else { return false }
        writer.add(video)
        videoInput = video

        func audioInput(channels: Int) -> AVAssetWriterInput? {
            let input = AVAssetWriterInput(mediaType: .audio, outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVNumberOfChannelsKey: channels,
                AVSampleRateKey: 44_100,
                AVEncoderBitRateKey: 128_000,
            ])
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else { return nil }
            writer.add(input)
            return input
        }
        if options.appAudio { appAudioInput = audioInput(channels: 2) }
        if options.microphone { micInput = audioInput(channels: 1) }
        return true
    }

    private func finish(completion: @escaping ([String: Any]?, FlutterError?) -> Void) {
        let respond = { (info: [String: Any]?, error: FlutterError?) in
            DispatchQueue.main.async { completion(info, error) }
        }
        guard let writer = writer, sessionStarted, let url = url, let writeURL = writeURL
        else {
            reset()
            return respond(nil, FlutterError(
                code: "failed", message: "No frames were captured", details: nil))
        }
        if writer.status == .failed {
            let message = writer.error?.localizedDescription ?? "Writer failed"
            reset()
            return respond(nil, FlutterError(code: "failed", message: message, details: nil))
        }
        videoInput?.markAsFinished()
        micInput?.markAsFinished()
        appAudioInput?.markAsFinished()
        writer.endSession(atSourceTime: lastTime)
        let duration = CMTimeGetSeconds(CMTimeSubtract(lastTime, firstTime))
        let size = self.size
        let hasAudio = audioSamples > 0
        let needsMix = options.needsMix
        writer.finishWriting { [weak self] in
            self?.queue.async { self?.reset() }
            guard writer.status == .completed else {
                try? FileManager.default.removeItem(at: writeURL)
                return respond(nil, FlutterError(
                    code: "failed",
                    message: writer.error?.localizedDescription ?? "Failed to finalize video",
                    details: nil))
            }
            let info: [String: Any] = [
                "path": url.path,
                "durationMs": Int(max(duration, 0) * 1000),
                "width": Int(size.width),
                "height": Int(size.height),
                "hasAudio": hasAudio,
            ]
            AudioMixer.finalizeRecording(at: url, mixAudio: needsMix) { error in
                if let error = error {
                    // The QuickTime recording is still at `url` and plays;
                    // better to hand it over than to lose it.
                    NSLog("bixat_screen_recorder: MP4 conversion failed, keeping the "
                        + "QuickTime recording: \(error.localizedDescription)")
                }
                respond(info, nil)
            }
        }
    }
}

/// Finishing steps for a recording: MP4 conversion and audio mixing.
/// `mixAudioTracks` rewrites a movie so that all its audio tracks become one
/// mixed AAC track; video is copied without re-encoding.
enum AudioMixer {
    /// Turns the fragmented QuickTime recording at [url] into a regular MP4
    /// in place: a passthrough copy (no re-encode) with the index up front,
    /// or, with [mixAudio], the audio-mixing rewrite. On failure [url] still
    /// holds the original recording, which plays everywhere AVFoundation does.
    static func finalizeRecording(
        at url: URL, mixAudio: Bool, completion: @escaping (Error?) -> Void
    ) {
        let fm = FileManager.default
        // Same folder, so the final swap is a rename on one volume.
        let tmp = url.deletingLastPathComponent().appendingPathComponent(
            ".bixat_final_\(UUID().uuidString).mp4")
        let done: (Error?) -> Void = { error in
            if let error = error {
                try? fm.removeItem(at: tmp)
                return completion(error)
            }
            do {
                _ = try fm.replaceItemAt(url, withItemAt: tmp)
                completion(nil)
            } catch {
                try? fm.removeItem(at: tmp)
                completion(error)
            }
        }
        if mixAudio { return mixAudioTracks(from: url, to: tmp, completion: done) }
        guard let export = AVAssetExportSession(
            asset: AVURLAsset(url: url), presetName: AVAssetExportPresetPassthrough)
        else {
            return done(NSError(
                domain: "bixat_screen_recorder", code: 2,
                userInfo: [NSLocalizedDescriptionKey: "Cannot create export session"]))
        }
        export.outputURL = tmp
        export.outputFileType = .mp4
        export.shouldOptimizeForNetworkUse = true
        export.exportAsynchronously {
            done(export.status == .completed ? nil : export.error ?? NSError(
                domain: "bixat_screen_recorder", code: 3,
                userInfo: [NSLocalizedDescriptionKey: "Export \(export.status.rawValue)"]))
        }
    }

    static func mixAudioTracks(
        from src: URL, to dst: URL, completion: @escaping (Error?) -> Void
    ) {
        let asset = AVURLAsset(url: src)
        guard let videoTrack = asset.tracks(withMediaType: .video).first else {
            return completion(NSError(
                domain: "bixat_screen_recorder", code: 1,
                userInfo: [NSLocalizedDescriptionKey: "No video track"]))
        }
        // Skip a source that never produced samples (e.g. mic muted at start).
        let audioTracks = asset.tracks(withMediaType: .audio).filter {
            $0.timeRange.duration.seconds > 0
        }

        let reader: AVAssetReader
        let writer: AVAssetWriter
        do {
            try? FileManager.default.removeItem(at: dst)
            reader = try AVAssetReader(asset: asset)
            writer = try AVAssetWriter(outputURL: dst, fileType: .mp4)
            writer.shouldOptimizeForNetworkUse = true
        } catch {
            return completion(error)
        }

        let videoOut = AVAssetReaderTrackOutput(track: videoTrack, outputSettings: nil)
        reader.add(videoOut)
        let videoIn = AVAssetWriterInput(
            mediaType: .video, outputSettings: nil,
            sourceFormatHint: (videoTrack.formatDescriptions.first as! CMFormatDescription))
        videoIn.transform = videoTrack.preferredTransform
        writer.add(videoIn)

        var pumps: [(AVAssetWriterInput, AVAssetReaderOutput)] = [(videoIn, videoOut)]
        if !audioTracks.isEmpty {
            let audioOut = AVAssetReaderAudioMixOutput(audioTracks: audioTracks, audioSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVSampleRateKey: 44_100,
                AVNumberOfChannelsKey: 2,
                AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false,
                AVLinearPCMIsBigEndianKey: false,
                AVLinearPCMIsNonInterleaved: false,
            ])
            reader.add(audioOut)
            let audioIn = AVAssetWriterInput(mediaType: .audio, outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVNumberOfChannelsKey: 2,
                AVSampleRateKey: 44_100,
                AVEncoderBitRateKey: 128_000,
            ])
            writer.add(audioIn)
            pumps.append((audioIn, audioOut))
        }

        guard reader.startReading(), writer.startWriting() else {
            return completion(reader.error ?? writer.error)
        }
        writer.startSession(atSourceTime: .zero)

        let group = DispatchGroup()
        for (index, (input, output)) in pumps.enumerated() {
            group.enter()
            var done = false
            let q = DispatchQueue(label: "bixat.screen_recorder.mix.\(index)")
            input.requestMediaDataWhenReady(on: q) {
                while input.isReadyForMoreMediaData && !done {
                    if let sample = output.copyNextSampleBuffer(), input.append(sample) {
                        continue
                    }
                    done = true
                    input.markAsFinished()
                    group.leave()
                }
            }
        }
        group.notify(queue: .global()) {
            if reader.status == .failed {
                writer.cancelWriting()
                return completion(reader.error)
            }
            writer.finishWriting {
                completion(writer.status == .completed ? nil : writer.error)
            }
        }
    }
}

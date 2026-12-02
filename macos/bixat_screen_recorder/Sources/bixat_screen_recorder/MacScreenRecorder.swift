import AVFoundation
import CoreGraphics
import Foundation
import ScreenCaptureKit

// No Flutter imports here on purpose: the recorder can be built and exercised
// with swiftc on its own (see README, "Development").

struct MacRecordingOptions {
    var fps = 30
    var maxResolution: Int? = 1080
    var bitrateKbps: Int?
    var showCursor = true
    var displayId: UInt32?
    var outputPath: String?
    var microphone = false
    var systemAudio = false

    /// Mic and system audio arrive as separate streams and get mixed after recording.
    var needsMix: Bool { microphone && systemAudio }

    init() {}

    init(_ args: [String: Any]) {
        fps = min(max(args["fps"] as? Int ?? 30, 1), 120)
        maxResolution = args["maxResolution"] as? Int
        bitrateKbps = args["bitrateKbps"] as? Int
        showCursor = args["showCursor"] as? Bool ?? true
        displayId = (args["displayId"] as? NSNumber)?.uint32Value
        outputPath = args["outputPath"] as? String
        let audio = args["audio"] as? String ?? "none"
        microphone = audio == "microphone" || audio == "both"
        systemAudio = audio == "system" || audio == "both"
    }
}

struct RecorderError: Error {
    let code: String
    let message: String

    static func failed(_ message: String) -> RecorderError {
        RecorderError(code: "failed", message: message)
    }
}

/// Records a display with ScreenCaptureKit into an MP4 (hardware H.264 + AAC)
/// via AVAssetWriter.
///
/// * Video + system audio: ScreenCaptureKit (system audio needs macOS 13).
/// * Microphone: AVCaptureSession (works on every supported macOS).
/// Both use the host clock for timestamps, so they line up in one file.
final class MacScreenRecorder: NSObject, SCStreamOutput, SCStreamDelegate,
    AVCaptureAudioDataOutputSampleBufferDelegate
{
    static var supportsSystemAudio: Bool {
        if #available(macOS 13.0, *) { return true }
        return false
    }

    static var supportedAudioSources: [String] {
        supportsSystemAudio
            ? ["none", "microphone", "system", "both"] : ["none", "microphone"]
    }

    private let queue = DispatchQueue(label: "bixat.screen_recorder.capture")

    // Main thread only.
    private var stream: SCStream?
    private var micSession: AVCaptureSession?
    private var isRecording = false
    private var starting = false

    // `queue` only.
    private var writer: AVAssetWriter?
    private var videoInput: AVAssetWriterInput?
    private var systemInput: AVAssetWriterInput?
    private var micInput: AVAssetWriterInput?
    private var sessionStarted = false
    private var firstTime = CMTime.invalid
    private var lastTime = CMTime.invalid
    private var audioSamples = 0
    private var size = CGSize.zero
    private var url: URL?
    private var writeURL: URL?
    private var needsMix = false

    // MARK: - Displays

    static func pixelSize(of display: SCDisplay) -> (Int, Int) {
        if let mode = CGDisplayCopyDisplayMode(display.displayID) {
            return (mode.pixelWidth, mode.pixelHeight)
        }
        return (display.width, display.height)
    }

    static func displays(_ completion: @escaping ([[String: Any]], Error?) -> Void) {
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) {
            content, error in
            let list = (content?.displays ?? []).map { d -> [String: Any] in
                let (w, h) = pixelSize(of: d)
                let main = d.displayID == CGMainDisplayID() ? " (main)" : ""
                return ["id": Int(d.displayID), "title": "Display \(d.displayID) · \(w)×\(h)\(main)"]
            }
            DispatchQueue.main.async { completion(list, error) }
        }
    }

    // MARK: - Start / stop (main thread)

    func start(_ options: MacRecordingOptions, completion: @escaping (RecorderError?) -> Void) {
        guard !isRecording, !starting else {
            return completion(RecorderError(
                code: "already_recording", message: "A recording is already in progress"))
        }
        guard CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() else {
            return completion(RecorderError(
                code: "permission_denied",
                message: "Grant Screen Recording access in System Settings › Privacy & "
                    + "Security, then restart the app."))
        }
        if options.systemAudio && !Self.supportsSystemAudio {
            return completion(RecorderError(
                code: "unsupported", message: "System audio needs macOS 13 or newer"))
        }

        starting = true
        let done: (RecorderError?) -> Void = { [weak self] error in
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.starting = false
                if let error = error {
                    self.teardown()
                    completion(error)
                } else {
                    self.isRecording = true
                    completion(nil)
                }
            }
        }

        guard options.microphone else { return begin(options, done) }
        AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
            guard granted else {
                return done(RecorderError(
                    code: "permission_denied", message: "Microphone access denied"))
            }
            self?.begin(options, done)
        }
    }

    func stop(_ completion: @escaping (Result<[String: Any], RecorderError>) -> Void) {
        guard isRecording, let stream = stream else {
            return completion(.failure(RecorderError(
                code: "not_recording", message: "No recording in progress")))
        }
        isRecording = false
        // Same clock as the sample timestamps.
        let end = CMClockGetTime(CMClockGetHostTimeClock())
        let mic = micSession
        let respond: (Result<[String: Any], RecorderError>) -> Void = { [weak self] r in
            DispatchQueue.main.async {
                self?.teardown()
                completion(r)
            }
        }
        DispatchQueue.global(qos: .userInitiated).async {
            mic?.stopRunning()
            stream.stopCapture { [weak self] _ in
                guard let self = self else { return }
                self.queue.async { self.finish(end: end, respond) }
            }
        }
    }

    private func teardown() {
        stream = nil
        micSession = nil
    }

    // MARK: - Setup

    private func begin(_ options: MacRecordingOptions, _ done: @escaping (RecorderError?) -> Void) {
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) {
            [weak self] content, error in
            guard let self = self else { return }
            guard let content = content else {
                return done(.failed(error?.localizedDescription ?? "No shareable content"))
            }
            let wanted = options.displayId ?? CGMainDisplayID()
            guard let display = content.displays.first(where: { $0.displayID == wanted })
                ?? (options.displayId == nil ? content.displays.first : nil)
            else {
                return done(.failed("Display \(wanted) not found"))
            }

            DispatchQueue.main.async {
                do {
                    try self.configure(display: display, options: options)
                } catch let e as RecorderError {
                    return done(e)
                } catch {
                    return done(.failed(error.localizedDescription))
                }
                let mic = self.micSession
                self.stream?.startCapture { error in
                    if let error = error {
                        return done(.failed(error.localizedDescription))
                    }
                    if let mic = mic {
                        DispatchQueue.global(qos: .userInitiated).async { mic.startRunning() }
                    }
                    done(nil)
                }
            }
        }
    }

    private func configure(display: SCDisplay, options: MacRecordingOptions) throws {
        var (w, h) = Self.pixelSize(of: display)
        if let max = options.maxResolution, max >= 16 {
            let short = min(w, h)
            if short > max {
                w = w * max / short
                h = h * max / short
            }
        }
        w = w / 2 * 2
        h = h / 2 * 2

        let fm = FileManager.default
        let url = options.outputPath.map { URL(fileURLWithPath: $0) }
            ?? fm.temporaryDirectory.appendingPathComponent(
                "bixat_recording_\(Int(Date().timeIntervalSince1970 * 1000)).mp4")
        try? fm.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? fm.removeItem(at: url)
        let writeURL = options.needsMix
            ? fm.temporaryDirectory.appendingPathComponent("bixat_unmixed_\(UUID().uuidString).mp4")
            : url

        // Writer + inputs (all inputs must exist before startWriting).
        let writer = try AVAssetWriter(outputURL: writeURL, fileType: .mp4)
        let bitrate = options.bitrateKbps.map { $0 * 1000 }
            ?? min(max(w * h * options.fps / 10, 1_000_000), 40_000_000)
        let video = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: w,
            AVVideoHeightKey: h,
            AVVideoCompressionPropertiesKey: [
                AVVideoAverageBitRateKey: bitrate,
                AVVideoExpectedSourceFrameRateKey: options.fps,
                AVVideoMaxKeyFrameIntervalKey: options.fps * 2,
                AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
            ],
        ])
        video.expectsMediaDataInRealTime = true
        guard writer.canAdd(video) else { throw RecorderError.failed("Cannot add video track") }
        writer.add(video)

        func audioInput(channels: Int) throws -> AVAssetWriterInput {
            let input = AVAssetWriterInput(mediaType: .audio, outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVNumberOfChannelsKey: channels,
                AVSampleRateKey: 48_000,
                AVEncoderBitRateKey: 128_000,
            ])
            input.expectsMediaDataInRealTime = true
            guard writer.canAdd(input) else { throw RecorderError.failed("Cannot add audio track") }
            writer.add(input)
            return input
        }
        let system = options.systemAudio ? try audioInput(channels: 2) : nil
        let micIn = options.microphone ? try audioInput(channels: 1) : nil

        // ScreenCaptureKit stream. It scales to w×h itself.
        let config = SCStreamConfiguration()
        config.width = w
        config.height = h
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(options.fps))
        config.showsCursor = options.showCursor
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.queueDepth = 6
        if options.systemAudio, #available(macOS 13.0, *) {
            config.capturesAudio = true
            config.sampleRate = 48_000
            config.channelCount = 2
        }
        let stream = SCStream(
            filter: SCContentFilter(display: display, excludingWindows: []),
            configuration: config, delegate: self)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        if options.systemAudio, #available(macOS 13.0, *) {
            try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: queue)
        }

        // Microphone.
        var session: AVCaptureSession?
        if options.microphone {
            guard let device = AVCaptureDevice.default(for: .audio) else {
                throw RecorderError(code: "unsupported", message: "No microphone found")
            }
            let s = AVCaptureSession()
            let input = try AVCaptureDeviceInput(device: device)
            let output = AVCaptureAudioDataOutput()
            output.setSampleBufferDelegate(self, queue: queue)
            guard s.canAddInput(input), s.canAddOutput(output) else {
                throw RecorderError.failed("Cannot open the microphone")
            }
            s.addInput(input)
            s.addOutput(output)
            session = s
        }

        queue.sync {
            reset()
            self.writer = writer
            self.videoInput = video
            self.systemInput = system
            self.micInput = micIn
            self.url = url
            self.writeURL = writeURL
            self.needsMix = options.needsMix
            self.size = CGSize(width: w, height: h)
        }
        self.stream = stream
        self.micSession = session
    }

    // MARK: - Samples (`queue`)

    func stream(
        _ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer,
        of type: SCStreamOutputType
    ) {
        guard CMSampleBufferIsValid(sample), CMSampleBufferDataIsReady(sample) else { return }
        if type == .screen {
            appendVideo(sample)
        } else if #available(macOS 13.0, *), type == .audio {
            appendAudio(sample, to: systemInput)
        }
    }

    func captureOutput(
        _ output: AVCaptureOutput, didOutput sample: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        appendAudio(sample, to: micInput)
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        // E.g. the display was disconnected. The writer stays open so a later
        // stop() still produces a playable file with what was captured.
        NSLog("bixat_screen_recorder: capture stopped: \(error.localizedDescription)")
    }

    private func appendVideo(_ sample: CMSampleBuffer) {
        // ScreenCaptureKit also delivers "idle" frames without pixels.
        guard
            let attachments = CMSampleBufferGetSampleAttachmentsArray(
                sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
            let raw = attachments.first?[.status] as? Int,
            SCFrameStatus(rawValue: raw) == .complete,
            let writer = writer, let input = videoInput, writer.status != .failed
        else { return }

        let pts = CMSampleBufferGetPresentationTimeStamp(sample)
        if !sessionStarted {
            guard writer.startWriting() else { return }
            writer.startSession(atSourceTime: pts)
            sessionStarted = true
            firstTime = pts
        }
        if input.isReadyForMoreMediaData, input.append(sample) {
            lastTime = pts
        }
    }

    private func appendAudio(_ sample: CMSampleBuffer, to input: AVAssetWriterInput?) {
        guard sessionStarted, let input = input, writer?.status == .writing,
            input.isReadyForMoreMediaData,
            CMSampleBufferGetPresentationTimeStamp(sample) >= firstTime
        else { return }
        if input.append(sample) { audioSamples += 1 }
    }

    // MARK: - Finish (`queue`)

    private func reset() {
        writer = nil
        videoInput = nil
        systemInput = nil
        micInput = nil
        sessionStarted = false
        firstTime = .invalid
        lastTime = .invalid
        audioSamples = 0
        size = .zero
        url = nil
        writeURL = nil
        needsMix = false
    }

    private func finish(
        end: CMTime, _ respond: @escaping (Result<[String: Any], RecorderError>) -> Void
    ) {
        guard let writer = writer, sessionStarted, let url = url, let writeURL = writeURL else {
            reset()
            return respond(.failure(.failed("No frames were captured")))
        }
        guard writer.status == .writing else {
            let message = writer.error?.localizedDescription ?? "Writer failed"
            reset()
            try? FileManager.default.removeItem(at: writeURL)
            return respond(.failure(.failed(message)))
        }

        // Frames only arrive when the screen changes, so end the file at the
        // moment stop() was called; the last frame is held until then.
        let endTime = CMTimeMaximum(end, lastTime)
        videoInput?.markAsFinished()
        systemInput?.markAsFinished()
        micInput?.markAsFinished()
        writer.endSession(atSourceTime: endTime)

        let info: [String: Any] = [
            "path": url.path,
            "durationMs": Int(max(CMTimeGetSeconds(CMTimeSubtract(endTime, firstTime)), 0) * 1000),
            "width": Int(size.width),
            "height": Int(size.height),
            "hasAudio": audioSamples > 0,
        ]
        let needsMix = self.needsMix
        reset()

        writer.finishWriting {
            guard writer.status == .completed else {
                try? FileManager.default.removeItem(at: writeURL)
                return respond(.failure(.failed(
                    writer.error?.localizedDescription ?? "Failed to finalize video")))
            }
            guard needsMix else { return respond(.success(info)) }
            AudioMixer.mixAudioTracks(from: writeURL, to: url) { error in
                try? FileManager.default.removeItem(at: writeURL)
                if let error = error {
                    respond(.failure(.failed("Audio mix failed: \(error.localizedDescription)")))
                } else {
                    respond(.success(info))
                }
            }
        }
    }
}

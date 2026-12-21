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
    /// Only this process's windows and audio.
    var onlyThisApp = false
    /// Everything except this process's windows and audio.
    var excludeThisApp = false
    /// Where to write the cursor track (see CursorTracker.swift).
    var cursorTrackPath: String?
    /// Also write keyboard shortcuts into the cursor track (Input Monitoring).
    var captureKeys = false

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
        onlyThisApp = args["onlyThisApp"] as? Bool ?? false
        excludeThisApp = args["excludeThisApp"] as? Bool ?? false
        cursorTrackPath = args["cursorTrackPath"] as? String
        captureKeys = args["captureKeys"] as? Bool ?? false
    }
}

struct RecorderError: Error {
    let code: String
    let message: String

    static func failed(_ message: String) -> RecorderError {
        RecorderError(code: "failed", message: message)
    }

    /// AVFoundation errors often say only "The operation could not be
    /// completed"; the useful part is in the underlying error.
    static func describe(_ error: Error?) -> String {
        guard let e = error as NSError? else { return "unknown error" }
        var parts = ["\(e.localizedDescription) (\(e.domain) \(e.code))"]
        var u = e.userInfo[NSUnderlyingErrorKey] as? NSError
        while let x = u {
            parts.append("\(x.domain) \(x.code)")
            u = x.userInfo[NSUnderlyingErrorKey] as? NSError
        }
        return parts.joined(separator: " ← ")
    }
}

/// Records a display with ScreenCaptureKit into an MP4 (hardware H.264 + AAC)
/// via AVAssetWriter.
///
/// * Video + system audio: ScreenCaptureKit (system audio needs macOS 13).
/// * Microphone: AVCaptureSession (works on every supported macOS).
/// Both use the host clock for timestamps, so they line up in one file.
///
/// Crash safety: while recording, the output path holds a fragmented
/// QuickTime movie (a fragment every 10 s), so if the app crashes or is
/// killed the file still plays up to the last fragment. stop() turns it into
/// a regular MP4 (passthrough copy, or the audio mix) in place. MP4
/// fragments aren't used because AVAssetWriter fails intermittently
/// (-16341) writing them with an audio track.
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
    private var cursorTracker: CursorTracker?
    /// The current recording's pauses (thread-safe; read on `queue` too).
    private var pauses = PauseTimeline()

    // `queue` only.
    private var writer: AVAssetWriter?
    private var videoInput: AVAssetWriterInput?
    private var systemInput: AVAssetWriterInput?
    private var micInput: AVAssetWriterInput?
    private var sessionStarted = false
    private var firstTime = CMTime.invalid
    private var lastTime = CMTime.invalid
    /// End (pts + duration) of the latest sample on any track.
    private var lastSampleEnd = CMTime.invalid
    private var frameDuration = CMTime(value: 1, timescale: 30)
    private var audioSamples = 0
    private var size = CGSize.zero
    private var url: URL?
    private var writeURL: URL?
    private var needsMix = false
    private var cursorEmbedded = false
    /// Gets the first frame's time.
    private var frameTracker: CursorTracker?
    /// Same object as `pauses`, for this queue.
    private var samplePauses = PauseTimeline()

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
        cursorTracker?.stop()
        cursorTracker = nil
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

    func pause() -> RecorderError? {
        guard isRecording else {
            return RecorderError(code: "not_recording", message: "No recording in progress")
        }
        pauses.pause()
        return nil
    }

    func resume() -> RecorderError? {
        guard isRecording else {
            return RecorderError(code: "not_recording", message: "No recording in progress")
        }
        pauses.resume()
        return nil
    }

    private func teardown() {
        stream = nil
        micSession = nil
        cursorTracker?.stop()
        cursorTracker = nil
    }

    // MARK: - Setup

    private func begin(
        _ options: MacRecordingOptions, attempt: Int = 0,
        _ done: @escaping (RecorderError?) -> Void
    ) {
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) {
            [weak self] content, error in
            guard let self = self else { return }
            guard let content = content else {
                return done(.failed(error?.localizedDescription ?? "No shareable content"))
            }
            // ScreenCaptureKit lists no displays while the screen is locked or
            // asleep, and when Screen Recording permission is missing (a
            // rebuilt, differently signed app binary can lose it).
            guard !content.displays.isEmpty else {
                return done(.failed(
                    "No displays available to record: the screen is locked or asleep, or "
                        + "this app lacks Screen Recording permission (System Settings › "
                        + "Privacy & Security › Screen Recording)."))
            }
            let wanted = options.displayId ?? CGMainDisplayID()
            guard var display = content.displays.first(where: { $0.displayID == wanted })
                ?? (options.displayId == nil ? content.displays.first : nil)
            else {
                return done(.failed("Display \(wanted) not found"))
            }

            var filter = SCContentFilter(display: display, excludingWindows: [])
            if !options.onlyThisApp, options.excludeThisApp {
                let pid = ProcessInfo.processInfo.processIdentifier
                if let me = content.applications.first(where: { $0.processID == pid }) {
                    filter = SCContentFilter(
                        display: display, excludingApplications: [me], exceptingWindows: [])
                } else if attempt < 4 {
                    // A window that was just shown can take a moment to be
                    // listed as shareable; don't silently record it.
                    return DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
                        self.begin(options, attempt: attempt + 1, done)
                    }
                } else {
                    let mine = content.windows.filter {
                        $0.owningApplication?.processID == pid && $0.isOnScreen
                    }
                    if mine.isEmpty {
                        NSLog("bixat_screen_recorder: excludeThisApp found no shareable "
                            + "windows of this app; recording the whole display")
                    } else {
                        filter = SCContentFilter(display: display, excludingWindows: mine)
                    }
                }
            }
            if options.onlyThisApp {
                switch Self.appFilter(content: content, preferred: display) {
                case .failure(let e):
                    // A window that was just shown can take a moment to be
                    // listed as shareable.
                    guard attempt < 4 else { return done(e) }
                    return DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
                        self.begin(options, attempt: attempt + 1, done)
                    }
                case .success(let (f, d)):
                    filter = f
                    display = d
                }
            }

            DispatchQueue.main.async {
                do {
                    try self.configure(display: display, filter: filter, options: options)
                } catch let e as RecorderError {
                    return done(e)
                } catch {
                    return done(.failed(error.localizedDescription))
                }
                if let tracker = self.cursorTracker {
                    tracker.start(
                        ownClicks: options.onlyThisApp || !options.excludeThisApp,
                        captureKeys: options.captureKeys)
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

    /// A filter with only this process's windows (and, on macOS 13+, only its
    /// audio), on [preferred] if the app has a window there, else on the
    /// display holding the app's largest window.
    static func appFilter(content: SCShareableContent, preferred: SCDisplay)
        -> Result<(SCContentFilter, SCDisplay), RecorderError>
    {
        let pid = ProcessInfo.processInfo.processIdentifier
        guard let app = content.applications.first(where: { $0.processID == pid }) else {
            return .failure(.failed(
                "This app has no window on screen to record (onlyThisApp)"))
        }
        let windows = content.windows.filter {
            $0.owningApplication?.processID == pid && $0.isOnScreen
                && $0.frame.width > 1 && $0.frame.height > 1
        }
        var display = preferred
        if !windows.contains(where: { $0.frame.intersects(preferred.frame) }),
            let main = windows.max(by: {
                $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height
            }),
            let holder = content.displays.first(where: {
                $0.frame.contains(CGPoint(x: main.frame.midX, y: main.frame.midY))
            })
        {
            display = holder
        }
        let filter = SCContentFilter(
            display: display, including: [app], exceptingWindows: [])
        return .success((filter, display))
    }

    private func configure(
        display: SCDisplay, filter: SCContentFilter, options: MacRecordingOptions
    ) throws {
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
        // Write to the output path itself, so a crash leaves the playable
        // recording where the caller expects it. stop() converts it in place.
        let writeURL = url

        // Writer + inputs (all inputs must exist before startWriting).
        let writer = try AVAssetWriter(outputURL: writeURL, fileType: .mov)
        writer.movieFragmentInterval = CMTime(seconds: 10, preferredTimescale: 600)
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
            // With onlyThisApp the filter limits audio to this app; this app's
            // own sound must not be excluded then (or ever: it's what a host
            // hears from the call).
            config.excludesCurrentProcessAudio = false
        }
        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        if options.systemAudio, #available(macOS 13.0, *) {
            try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: queue)
        }

        // Cursor track: started with the capture, times re-based to the
        // first frame.
        let pauses = PauseTimeline()
        let tracker = try options.cursorTrackPath.map {
            try CursorTracker(path: $0, displayID: display.displayID, pauses: pauses)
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
            self.cursorEmbedded = options.showCursor
            self.frameTracker = tracker
            self.size = CGSize(width: w, height: h)
            self.frameDuration = CMTime(value: 1, timescale: CMTimeScale(options.fps))
            self.samplePauses = pauses
        }
        self.stream = stream
        self.micSession = session
        self.cursorTracker = tracker
        self.pauses = pauses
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

        let captured = CMSampleBufferGetPresentationTimeStamp(sample)
        if !sessionStarted {
            guard writer.startWriting() else { return }
            writer.startSession(atSourceTime: captured)
            sessionStarted = true
            firstTime = captured
            frameTracker?.setFirstFrame(CMTimeGetSeconds(captured))
        }
        // Paused: dropped. After a pause: moved back by the time paused.
        guard let pts = samplePauses.shifted(captured, since: firstTime),
            let sample = PauseTimeline.retime(sample, by: CMTimeSubtract(captured, pts))
        else { return }
        if input.isReadyForMoreMediaData, input.append(sample) {
            lastTime = pts
            noteEnd(CMTimeAdd(pts, frameDuration))
        }
    }

    private func appendAudio(_ sample: CMSampleBuffer, to input: AVAssetWriterInput?) {
        let captured = CMSampleBufferGetPresentationTimeStamp(sample)
        guard sessionStarted, let input = input, writer?.status == .writing,
            input.isReadyForMoreMediaData, captured >= firstTime
        else { return }
        let d = CMSampleBufferGetDuration(sample)
        // A buffer that reaches into a pause is dropped whole, so buffers
        // before and after a pause never overlap.
        if d.isNumeric,
            samplePauses.paused(from: captured, to: CMTimeAdd(captured, d)) > .zero
        {
            return
        }
        guard let pts = samplePauses.shifted(captured, since: firstTime),
            let sample = PauseTimeline.retime(sample, by: CMTimeSubtract(captured, pts))
        else { return }
        if input.append(sample) {
            audioSamples += 1
            noteEnd(d.isNumeric ? CMTimeAdd(pts, d) : pts)
        }
    }

    private func noteEnd(_ t: CMTime) {
        if !lastSampleEnd.isValid || t > lastSampleEnd { lastSampleEnd = t }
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
        lastSampleEnd = .invalid
        audioSamples = 0
        size = .zero
        url = nil
        writeURL = nil
        needsMix = false
        cursorEmbedded = false
        frameTracker = nil
    }

    /// Error-message suffix naming the partial recording that was kept.
    static func keptNote(_ url: URL) -> String {
        FileManager.default.fileExists(atPath: url.path)
            ? " (partial recording kept at \(url.path))" : ""
    }

    private func finish(
        end: CMTime, _ respond: @escaping (Result<[String: Any], RecorderError>) -> Void
    ) {
        guard let writer = writer, sessionStarted, let url = url, let writeURL = writeURL else {
            reset()
            return respond(.failure(.failed("No frames were captured")))
        }
        guard writer.status == .writing else {
            // Keep the file: the fragments written before the failure still
            // play, and the caller may be able to salvage them.
            let message = "Writer failed: " + RecorderError.describe(writer.error)
                + Self.keptNote(writeURL)
            reset()
            return respond(.failure(.failed(message)))
        }

        // Frames only arrive when the screen changes, so end the file at the
        // moment stop() was called; the last frame is held until then. Never
        // end before a sample already written finishes: the fragmented
        // writer fails to finalize (-16341) if the session cuts one short.
        // Stopped while paused: the video ends where the pause began.
        let end = CMTimeSubtract(end, samplePauses.paused(from: firstTime, to: end))
        let endTime = lastSampleEnd.isValid ? CMTimeMaximum(end, lastSampleEnd) : end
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
            // Host clock (same as CACurrentMediaTime): video t = 0.
            "firstFrameHostTime": CMTimeGetSeconds(firstTime),
            // ScreenCaptureKit draws the cursor when showsCursor is set.
            "cursorEmbedded": cursorEmbedded,
        ]
        let needsMix = self.needsMix
        reset()

        writer.finishWriting {
            guard writer.status == .completed else {
                // Keep the fragmented movie: everything up to the last
                // fragment still plays and can be salvaged.
                return respond(.failure(.failed(
                    "Failed to finalize video: " + RecorderError.describe(writer.error)
                        + Self.keptNote(writeURL))))
            }
            AudioMixer.finalizeRecording(at: writeURL, mixAudio: needsMix) { error in
                if let error = error {
                    // The fragmented QuickTime recording is still at `url` and
                    // plays; better to hand it over than to lose it.
                    NSLog("bixat_screen_recorder: MP4 conversion failed, keeping the "
                        + "QuickTime recording: \(RecorderError.describe(error))")
                }
                respond(.success(info))
            }
        }
    }
}

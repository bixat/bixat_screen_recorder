import Cocoa

// The cursor track (`RecordingOptions.cursorTrackPath`) on macOS. Same file
// as the Rust backends write (rust/src/desktop/cursor_track.rs): one JSON
// object per line, `t` in seconds since the video's first frame, `x`/`y`
// normalized to the recorded display (top-left origin), 6 decimals each.
// Both are checked against test/fixtures/cursor_lines.txt.
//
// No Flutter imports, like MacScreenRecorder.swift.

/// Pure helpers (unit-tested) for the NDJSON cursor track.
enum InputMath {
    /// `p` is a global AppKit point (bottom-left origin). `bounds` is the display's
    /// CGDisplayBounds (global top-left origin). Result is not clamped.
    static func normalize(_ p: CGPoint, bounds: CGRect, primaryHeight: CGFloat) -> (x: Double, y: Double) {
        let topLeftY = primaryHeight - p.y
        return (
            Double((p.x - bounds.minX) / bounds.width),
            Double((topLeftY - bounds.minY) / bounds.height)
        )
    }

    /// Fixed 6 decimals; NaN and infinities are 0.
    private static func num(_ v: Double) -> String {
        String(format: "%.6f", v.isFinite ? v : 0)
    }

    static func sampleLine(t: Double, x: Double, y: Double, kind: String) -> String {
        "{\"t\":\(num(t)),\"x\":\(num(x)),\"y\":\(num(y)),\"k\":\"\(kind)\"}"
    }

    static func clickLine(t: Double, x: Double, y: Double, button: Int) -> String {
        "{\"t\":\(num(t)),\"x\":\(num(x)),\"y\":\(num(y)),\"b\":\(button)}"
    }

    static func button(for type: NSEvent.EventType) -> Int {
        switch type {
        case .leftMouseDown: return 0
        case .rightMouseDown: return 1
        default: return 2
        }
    }
}

struct CursorKey: Hashable {
    let hx: Double, hy: Double, w: Double, h: Double
    init(_ c: NSCursor) {
        hx = Double(c.hotSpot.x); hy = Double(c.hotSpot.y)
        w = Double(c.image.size.width); h = Double(c.image.size.height)
    }
}

/// Maps a cursor to a CursorKind name: cheap (hotSpot,size) key first, TIFF hash
/// only on ties / no match; results cached per key.
final class CursorClassifier {
    private let entries: [(name: String, key: CursorKey, hash: Int?)]
    private var cache: [CursorKey: String] = [:]

    static func tiffHash(_ c: NSCursor) -> Int? { c.image.tiffRepresentation?.hashValue }

    init() {
        let all: [(String, NSCursor)] = [
            ("arrow", .arrow), ("pointingHand", .pointingHand), ("iBeam", .iBeam),
            ("crosshair", .crosshair), ("resizeLeftRight", .resizeLeftRight),
            ("resizeUpDown", .resizeUpDown), ("closedHand", .closedHand),
        ]
        entries = all.map { ($0.0, CursorKey($0.1), CursorClassifier.tiffHash($0.1)) }
    }

    func classify(_ c: NSCursor) -> String {
        let key = CursorKey(c)
        if let k = cache[key] { return k }
        let matches = entries.filter { $0.key == key }
        var kind = "arrow"
        if matches.count == 1 {
            kind = matches[0].name
        } else if let h = CursorClassifier.tiffHash(c) {
            let pool = matches.isEmpty ? entries : matches
            if let m = pool.first(where: { $0.hash == h }) { kind = m.name }
        }
        cache[key] = kind
        return kind
    }
}

/// The track file. Times passed in are host times (`CACurrentMediaTime`,
/// the clock of ScreenCaptureKit's sample times); lines hold
/// `t = host time − first frame`. Events before `setFirstFrame` wait in
/// memory; those earlier than the first frame are dropped. Not thread-safe:
/// `CursorTracker` uses it from one queue.
final class CursorTrackFile {
    private enum Event {
        case sample(t: Double, x: Double, y: Double, kind: String)
        case click(t: Double, x: Double, y: Double, button: Int)

        var hostTime: Double {
            switch self {
            case .sample(let t, _, _, _), .click(let t, _, _, _): return t
            }
        }
    }

    /// About 80 s of samples at 120 Hz; older pending events are dropped.
    static let maxPending = 10_000

    private let handle: FileHandle
    private var firstFrame: Double?
    private var pending: [Event] = []
    private var buffer = ""
    /// The recording's pauses: events inside one are dropped, later ones
    /// move back by the time paused, like the video.
    var pauses: PauseTimeline?
    private(set) var samples = 0
    private(set) var clicks = 0

    /// Creates (or truncates) the file at `path`.
    init(path: String) throws {
        guard FileManager.default.createFile(atPath: path, contents: nil),
            let handle = FileHandle(forWritingAtPath: path)
        else {
            throw RecorderError.failed("Cannot create the cursor track \(path)")
        }
        self.handle = handle
    }

    /// The first video frame's host time. Only the first call counts.
    func setFirstFrame(_ hostTime: Double) {
        guard firstFrame == nil else { return }
        firstFrame = hostTime
        let waiting = pending
        pending = []
        waiting.forEach(write)
    }

    func sample(hostTime: Double, x: Double, y: Double, kind: String) {
        push(.sample(t: hostTime, x: x, y: y, kind: kind))
    }

    func click(hostTime: Double, x: Double, y: Double, button: Int) {
        push(.click(t: hostTime, x: x, y: y, button: button))
    }

    /// Puts every line written so far on disk.
    func flush() {
        guard !buffer.isEmpty else { return }
        try? handle.write(contentsOf: Data(buffer.utf8))
        buffer = ""
    }

    func close() {
        flush()
        try? handle.close()
    }

    private func push(_ event: Event) {
        if firstFrame != nil { return write(event) }
        if pending.count >= Self.maxPending { pending.removeFirst() }
        pending.append(event)
    }

    private func write(_ event: Event) {
        guard let first = firstFrame else { return }
        let t: Double
        if let pauses = pauses {
            guard let m = pauses.mediaTime(event.hostTime, first: first) else { return }
            t = m
        } else {
            t = event.hostTime - first
        }
        guard t >= 0 else { return }
        switch event {
        case .sample(_, let x, let y, let kind):
            buffer += InputMath.sampleLine(t: t, x: x, y: y, kind: kind) + "\n"
            samples += 1
        case .click(_, let x, let y, let button):
            buffer += InputMath.clickLine(t: t, x: x, y: y, button: button) + "\n"
            clicks += 1
        }
    }
}

/// Samples the cursor at 120 Hz and logs mouse-down events into a
/// `CursorTrackFile` while a recording runs. `start` and `stop` on the main
/// thread; `setFirstFrame` from any thread.
final class CursorTracker {
    private let queue = DispatchQueue(label: "bixat.screen_recorder.cursor")
    private let file: CursorTrackFile  // `queue` only
    private let bounds: CGRect
    private let primaryHeight: CGFloat
    private var monitors: [Any] = []
    private var sampleTimer: DispatchSourceTimer?
    private var flushTimer: DispatchSourceTimer?
    private(set) var isTracking = false

    // Cursor classification (main thread).
    private let classifier = CursorClassifier()
    private var lastKind = "arrow"
    private var lastKindCheck: CFTimeInterval = 0

    /// Creates the track at `path` for `displayID`.
    init(path: String, displayID: CGDirectDisplayID, pauses: PauseTimeline? = nil) throws {
        let b = CGDisplayBounds(displayID)
        guard b.width > 0, b.height > 0 else {
            throw RecorderError.failed("Display \(displayID) has no bounds")
        }
        file = try CursorTrackFile(path: path)
        file.pauses = pauses
        bounds = b
        primaryHeight = CGDisplayBounds(CGMainDisplayID()).height
    }

    /// `ownClicks`: also log clicks in this app's windows (they are recorded
    /// unless `excludeThisApp`).
    func start(ownClicks: Bool) {
        guard !isTracking else { return }
        isTracking = true
        let mask: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        if let m = NSEvent.addGlobalMonitorForEvents(matching: mask, handler: { [weak self] e in
            self?.handle(e)
        }) {
            monitors.append(m)
        } else {
            NSLog("bixat_screen_recorder: no global mouse monitor; clicks are not tracked")
        }
        if ownClicks,
            let m = NSEvent.addLocalMonitorForEvents(matching: mask, handler: { [weak self] e in
                self?.handle(e)
                return e
            })
        {
            monitors.append(m)
        }

        let st = DispatchSource.makeTimerSource(queue: .main)
        st.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / 120))
        st.setEventHandler { [weak self] in self?.sample() }
        st.resume()
        sampleTimer = st

        let ft = DispatchSource.makeTimerSource(queue: queue)
        ft.schedule(deadline: .now() + 1, repeating: 1)
        ft.setEventHandler { [weak self] in self?.file.flush() }
        ft.resume()
        flushTimer = ft
    }

    /// The first video frame's host time (`CMSampleBuffer` presentation time
    /// on the host clock, in seconds).
    func setFirstFrame(_ hostTime: Double) {
        queue.async { self.file.setFirstFrame(hostTime) }
    }

    /// Stops tracking and closes the file; returns the number of samples and
    /// clicks written.
    @discardableResult
    func stop() -> (samples: Int, clicks: Int) {
        if isTracking {
            isTracking = false
            monitors.forEach(NSEvent.removeMonitor)
            monitors = []
            sampleTimer?.cancel()
            sampleTimer = nil
            flushTimer?.cancel()
            flushTimer = nil
        }
        return queue.sync {
            file.close()
            return (file.samples, file.clicks)
        }
    }

    private func handle(_ e: NSEvent) {
        switch e.type {
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            let now = CACurrentMediaTime()
            let p = pos()
            let button = InputMath.button(for: e.type)
            queue.async { self.file.click(hostTime: now, x: p.x, y: p.y, button: button) }
        default:
            break  // movement is captured by the 120 Hz sampler
        }
    }

    private func pos() -> (x: Double, y: Double) {
        InputMath.normalize(NSEvent.mouseLocation, bounds: bounds, primaryHeight: primaryHeight)
    }

    private func sample() {
        guard isTracking else { return }
        let now = CACurrentMediaTime()
        let p = pos()
        let kind = currentKind()
        queue.async { self.file.sample(hostTime: now, x: p.x, y: p.y, kind: kind) }
    }

    private func currentKind() -> String {
        let t = CACurrentMediaTime()
        if t - lastKindCheck < 0.1 { return lastKind }
        lastKindCheck = t
        if let cur = NSCursor.currentSystem { lastKind = classifier.classify(cur) }
        return lastKind
    }
}

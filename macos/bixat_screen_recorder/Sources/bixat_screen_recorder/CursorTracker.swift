import Carbon.HIToolbox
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

    /// `{"t":1.000000,"key":"K","mods":["shift","cmd"]}`; the key is JSON
    /// escaped. Mods are written in the order given (ctrl, alt, shift, cmd).
    static func keyLine(t: Double, key: String, mods: [String]) -> String {
        var escaped = ""
        for c in key.unicodeScalars {
            switch c {
            case "\"": escaped += "\\\""
            case "\\": escaped += "\\\\"
            default:
                if c.value < 0x20 {
                    escaped += String(format: "\\u%04x", c.value)
                } else {
                    escaped.unicodeScalars.append(c)
                }
            }
        }
        let list = mods.map { "\"\($0)\"" }.joined(separator: ",")
        return "{\"t\":\(num(t)),\"key\":\"\(escaped)\",\"mods\":[\(list)]}"
    }

    /// Whether a key press may be recorded: only shortcuts, never typed
    /// text. True iff ctrl, alt or cmd is held, or the key is Esc or
    /// F1–F24. Matches `keep_key` in rust/src/desktop/cursor_input.rs, with
    /// one macOS rule: Option is the AltGr equivalent (`@ € [ ] { } | \ ~`
    /// on German/French/Nordic layouts), so a press whose only non-Shift
    /// modifier is Option is dropped unless the key is Esc, F1–F24 or a
    /// named non-printing key (Tab, arrows, Backspace...). With ⌘ or ⌃ held
    /// it is a shortcut as usual.
    static func keepKey(_ key: String, mods: [String]) -> Bool {
        let optionOnly = mods.contains("alt") && !mods.contains("ctrl") && !mods.contains("cmd")
        if optionOnly {
            return key.count > 1 && key != "Space" && key != "Enter"
                || isEscOrFunctionKey(key)
        }
        if mods.contains(where: { $0 == "ctrl" || $0 == "alt" || $0 == "cmd" }) { return true }
        return isEscOrFunctionKey(key)
    }

    private static func isEscOrFunctionKey(_ key: String) -> Bool {
        if key == "Esc" { return true }
        guard key.hasPrefix("F"), let n = Int(key.dropFirst()),
            key.dropFirst().allSatisfy({ $0.isASCII && $0.isNumber })
        else { return false }
        return (1...24).contains(n)
    }

    /// The modifiers held, in track order (ctrl, alt, shift, cmd).
    static func mods(control: Bool, alt: Bool, shift: Bool, command: Bool) -> [String] {
        [(control, "ctrl"), (alt, "alt"), (shift, "shift"), (command, "cmd")]
            .filter { $0.0 }.map { $0.1 }
    }

    /// The track's name for a US-layout virtual key code (`kVK_ANSI_*`);
    /// punctuation is the base (unshifted) character. Nil for modifiers
    /// and unknown keys.
    static func keyName(forKeyCode code: Int) -> String? {
        keyNames[code]
    }

    /// The track's name for what a layout types for a key with no
    /// modifiers: letters upper-case, other printable ASCII as is. Nil for
    /// anything else (non-Latin layouts, dead keys, control characters).
    static func name(forBaseCharacter s: String) -> String? {
        guard s.unicodeScalars.count == 1, let c = s.unicodeScalars.first, c.isASCII,
            c.value > 0x20, c.value < 0x7f
        else { return nil }
        return s.uppercased()
    }

    /// Key names that depend on the layout: letters, digits and punctuation.
    /// Esc, Enter, arrows, F-keys and the like are the same on every layout.
    private static func isLayoutKey(_ name: String) -> Bool { name.count == 1 }

    /// The name of the key for a key code on the current keyboard layout
    /// (its base, no-modifier character), so ⌘C on Dvorak reads C. Falls
    /// back to the US table when the layout has no ASCII character for it.
    /// Main thread (Text Input Sources).
    static func layoutKeyName(forKeyCode code: Int) -> String? {
        guard let us = keyNames[code] else { return nil }
        guard isLayoutKey(us), let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
            let ptr = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData)
        else { return us }
        let data = Unmanaged<CFData>.fromOpaque(ptr).takeUnretainedValue() as Data
        var dead: UInt32 = 0
        var chars = [UniChar](repeating: 0, count: 4)
        var length = 0
        let status = data.withUnsafeBytes { raw -> OSStatus in
            guard let layout = raw.bindMemory(to: UCKeyboardLayout.self).baseAddress else {
                return -1
            }
            return UCKeyTranslate(
                layout, UInt16(code), UInt16(kUCKeyActionDown), 0, UInt32(LMGetKbdType()),
                OptionBits(kUCKeyTranslateNoDeadKeysBit), &dead, chars.count, &length, &chars)
        }
        guard status == noErr, length > 0 else { return us }
        return name(forBaseCharacter: String(utf16CodeUnits: chars, count: length)) ?? us
    }

    private static let keyNames: [Int: String] = [
        0: "A", 1: "S", 2: "D", 3: "F", 4: "H", 5: "G", 6: "Z", 7: "X", 8: "C", 9: "V",
        11: "B", 12: "Q", 13: "W", 14: "E", 15: "R", 16: "Y", 17: "T",
        18: "1", 19: "2", 20: "3", 21: "4", 22: "6", 23: "5", 24: "=", 25: "9", 26: "7",
        27: "-", 28: "8", 29: "0", 30: "]", 31: "O", 32: "U", 33: "[", 34: "I", 35: "P",
        36: "Enter", 37: "L", 38: "J", 39: "'", 40: "K", 41: ";", 42: "\\", 43: ",", 44: "/",
        45: "N", 46: "M", 47: ".", 48: "Tab", 49: "Space", 50: "`", 51: "Backspace",
        53: "Esc", 76: "Enter", 117: "Delete",
        123: "Left", 124: "Right", 125: "Down", 126: "Up",
        122: "F1", 120: "F2", 99: "F3", 118: "F4", 96: "F5", 97: "F6", 98: "F7", 100: "F8",
        101: "F9", 109: "F10", 103: "F11", 111: "F12", 105: "F13", 107: "F14", 113: "F15",
        106: "F16", 64: "F17", 79: "F18", 80: "F19", 90: "F20",
    ]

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
        case key(t: Double, key: String, mods: [String])

        var hostTime: Double {
            switch self {
            case .sample(let t, _, _, _), .click(let t, _, _, _), .key(let t, _, _): return t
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

    /// A key press. Only shortcuts are recorded (`InputMath.keepKey`);
    /// anything else is dropped here, so no caller can write typed text.
    func key(hostTime: Double, key: String, mods: [String]) {
        guard InputMath.keepKey(key, mods: mods) else { return }
        push(.key(t: hostTime, key: key, mods: mods))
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
        case .key(_, let key, let mods):
            buffer += InputMath.keyLine(t: t, key: key, mods: mods) + "\n"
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
    private var keyTap: CFMachPort?
    private var keySource: CFRunLoopSource?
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
    /// `captureKeys`: also log keyboard shortcuts (needs Input Monitoring).
    func start(ownClicks: Bool, captureKeys: Bool = false) {
        guard !isTracking else { return }
        isTracking = true
        if captureKeys { startKeyTap() }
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
            stopKeyTap()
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

    /// A listen-only tap for key-down events. Without Input Monitoring the
    /// tap cannot be created: the track then has no keys, the recording is
    /// not affected. Ask with `requestInputMonitoringAccess()` first.
    private func startKeyTap() {
        guard CGPreflightListenEventAccess() else {
            NSLog("bixat_screen_recorder: no Input Monitoring permission; shortcuts are not tracked")
            return
        }
        let callback: CGEventTapCallBack = { _, type, event, refcon in
            guard let refcon = refcon else { return Unmanaged.passUnretained(event) }
            let tracker = Unmanaged<CursorTracker>.fromOpaque(refcon).takeUnretainedValue()
            tracker.handleKey(type: type, event: event)
            return Unmanaged.passUnretained(event)
        }
        guard
            let tap = CGEvent.tapCreate(
                tap: .cgSessionEventTap, place: .headInsertEventTap, options: .listenOnly,
                eventsOfInterest: CGEventMask(1 << CGEventType.keyDown.rawValue),
                callback: callback, userInfo: Unmanaged.passUnretained(self).toOpaque())
        else {
            NSLog("bixat_screen_recorder: cannot create the key tap; shortcuts are not tracked")
            return
        }
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        keyTap = tap
        keySource = source
    }

    private func stopKeyTap() {
        if let tap = keyTap {
            CGEvent.tapEnable(tap: tap, enable: false)
            CFMachPortInvalidate(tap)
        }
        if let source = keySource { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        keyTap = nil
        keySource = nil
    }

    /// Runs in the tap callback on the main run loop. The privacy filter
    /// runs here, before anything is queued: typed characters go no further.
    fileprivate func handleKey(type: CGEventType, event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap = keyTap { CGEvent.tapEnable(tap: tap, enable: true) }
            return
        }
        guard type == .keyDown,
            event.getIntegerValueField(.keyboardEventAutorepeat) == 0,
            let key = InputMath.layoutKeyName(
                forKeyCode: Int(event.getIntegerValueField(.keyboardEventKeycode)))
        else { return }
        let f = event.flags
        let mods = InputMath.mods(
            control: f.contains(.maskControl), alt: f.contains(.maskAlternate),
            shift: f.contains(.maskShift), command: f.contains(.maskCommand))
        guard InputMath.keepKey(key, mods: mods) else { return }
        let now = CACurrentMediaTime()
        queue.async { self.file.key(hostTime: now, key: key, mods: mods) }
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

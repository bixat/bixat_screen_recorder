import Cocoa
import CoreMedia
import FlutterMacOS
import XCTest

@testable import bixat_screen_recorder

/// The plugin's cursor tracker (CursorTracker.swift). Run with
/// `xcodebuild test -workspace Runner.xcworkspace -scheme Runner` in
/// example/macos, after `flutter build macos --debug` in example/.
class RunnerTests: XCTestCase {

  func testNormalizePrimaryDisplay() {
    let bounds = CGRect(x: 0, y: 0, width: 1000, height: 800)
    // AppKit (bottom-left): y=700 is 100 from the top.
    let p = InputMath.normalize(CGPoint(x: 500, y: 700), bounds: bounds, primaryHeight: 800)
    XCTAssertEqual(p.x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(p.y, 0.125, accuracy: 1e-9)
  }

  func testNormalizeSecondaryLeftOfPrimary() {
    // Secondary 1000x800 placed left of primary (negative x), same top edge.
    let bounds = CGRect(x: -1000, y: 0, width: 1000, height: 800)
    let p = InputMath.normalize(CGPoint(x: -250, y: 600), bounds: bounds, primaryHeight: 800)
    XCTAssertEqual(p.x, 0.75, accuracy: 1e-9)
    XCTAssertEqual(p.y, 0.25, accuracy: 1e-9)
  }

  func testNormalizeSecondaryAbovePrimary() {
    // Secondary 1000x600 above primary: top-left origin (0,-600).
    // AppKit y for its top edge is primaryHeight + 600 = 1400.
    let bounds = CGRect(x: 0, y: -600, width: 1000, height: 600)
    let p = InputMath.normalize(CGPoint(x: 100, y: 1100), bounds: bounds, primaryHeight: 800)
    XCTAssertEqual(p.x, 0.1, accuracy: 1e-9)
    XCTAssertEqual(p.y, 0.5, accuracy: 1e-9)  // 300 below its top
  }

  func testNormalizeKeepsOutOfRange() {
    let bounds = CGRect(x: 0, y: 0, width: 1000, height: 800)
    let p = InputMath.normalize(CGPoint(x: -100, y: 900), bounds: bounds, primaryHeight: 800)
    XCTAssertEqual(p.x, -0.1, accuracy: 1e-9)
    XCTAssertEqual(p.y, -0.125, accuracy: 1e-9)
  }

  func testSampleLineIsValidJSON() throws {
    let line = InputMath.sampleLine(t: 1.234, x: 0.5, y: 0.25, kind: "iBeam")
    XCTAssertFalse(line.contains("\n"))
    let o = try JSONSerialization.jsonObject(with: Data(line.utf8)) as! [String: Any]
    XCTAssertEqual(o["t"] as! Double, 1.234, accuracy: 1e-6)
    XCTAssertEqual(o["x"] as! Double, 0.5, accuracy: 1e-6)
    XCTAssertEqual(o["y"] as! Double, 0.25, accuracy: 1e-6)
    XCTAssertEqual(o["k"] as! String, "iBeam")
  }

  func testClickLineIsValidJSON() throws {
    let line = InputMath.clickLine(t: 1.3, x: -0.1, y: 0.25, button: 1)
    let o = try JSONSerialization.jsonObject(with: Data(line.utf8)) as! [String: Any]
    XCTAssertEqual(o["t"] as! Double, 1.3, accuracy: 1e-6)
    XCTAssertEqual(o["x"] as! Double, -0.1, accuracy: 1e-6)
    XCTAssertEqual(o["b"] as! Int, 1)
    XCTAssertNil(o["k"])
  }

  func testNonFiniteBecomesZero() throws {
    let line = InputMath.sampleLine(t: 0, x: .nan, y: .infinity, kind: "arrow")
    let o = try JSONSerialization.jsonObject(with: Data(line.utf8)) as! [String: Any]
    XCTAssertEqual(o["x"] as! Double, 0)
    XCTAssertEqual(o["y"] as! Double, 0)
  }

  func testLinesHaveSixDecimals() {
    XCTAssertEqual(
      InputMath.sampleLine(t: 0.008333, x: 0.5, y: 0.25, kind: "iBeam"),
      #"{"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}"#)
    XCTAssertEqual(
      InputMath.clickLine(t: 1, x: 0.1, y: 0.9, button: 0),
      #"{"t":1.000000,"x":0.100000,"y":0.900000,"b":0}"#)
  }

  /// test/fixtures/cursor_lines.txt, which the Rust writer's tests check
  /// too: the same input gives the same bytes on every OS.
  func testLinesMatchTheSharedGoldenFile() throws {
    let url = URL(fileURLWithPath: #filePath)
      .deletingLastPathComponent()  // RunnerTests
      .deletingLastPathComponent()  // macos
      .deletingLastPathComponent()  // example
      .deletingLastPathComponent()  // package root
      .appendingPathComponent("test/fixtures/cursor_lines.txt")
    let golden = try String(contentsOf: url, encoding: .utf8)
    var cases = 0
    for row in golden.split(separator: "\n") where !row.hasPrefix("#") {
      let f = row.split(separator: "\t", omittingEmptySubsequences: false).map(String.init)
      XCTAssertEqual(f.count, 6, row.description)
      guard f.count == 6, let t = Double(f[1]) else { continue }
      if f[0] == "k" {
        // Key: f[2] is the key, f[3] the mods ("-" for none).
        let mods = f[3] == "-" ? [] : f[3].split(separator: ",").map(String.init)
        XCTAssertEqual(InputMath.keyLine(t: t, key: f[2], mods: mods), f[5], row.description)
        cases += 1
        continue
      }
      guard let x = Double(f[2]), let y = Double(f[3]) else { continue }
      let line: String
      switch f[0] {
      case "s": line = InputMath.sampleLine(t: t, x: x, y: y, kind: f[4])
      case "c": line = InputMath.clickLine(t: t, x: x, y: y, button: Int(f[4])!)
      default:
        XCTFail("unknown row type \(f[0])")
        continue
      }
      XCTAssertEqual(line, f[5], row.description)
      cases += 1
    }
    XCTAssertGreaterThanOrEqual(cases, 8)
  }

  func testPlainLettersAreDropped() {
    for key in ["A", "K", "Z", "0", "9", "Space", ",", "/"] {
      XCTAssertFalse(InputMath.keepKey(key, mods: []), key)
    }
  }

  func testShiftOnlyIsDropped() {
    for key in ["A", "1", ";", "Space", "Tab"] {
      XCTAssertFalse(InputMath.keepKey(key, mods: ["shift"]), key)
    }
  }

  func testEnterAloneIsDropped() {
    for key in ["Enter", "Tab", "Backspace", "Delete", "Up", "Down", "Left", "Right"] {
      XCTAssertFalse(InputMath.keepKey(key, mods: []), key)
      XCTAssertFalse(InputMath.keepKey(key, mods: ["shift"]), key)
    }
  }

  func testCmdKIsKept() {
    XCTAssertTrue(InputMath.keepKey("K", mods: ["cmd"]))
    XCTAssertTrue(InputMath.keepKey("K", mods: ["shift", "cmd"]))
    XCTAssertTrue(InputMath.keepKey("C", mods: ["ctrl"]))
    XCTAssertTrue(InputMath.keepKey("Tab", mods: ["alt"]))
  }

  func testOptionOnlyTypedCharactersAreDropped() {
    // Option is AltGr on German/French/Nordic layouts: ⌥L types @ etc.
    XCTAssertFalse(InputMath.keepKey("L", mods: ["alt"]))
    XCTAssertFalse(InputMath.keepKey("2", mods: ["alt", "shift"]))
    XCTAssertFalse(InputMath.keepKey("7", mods: ["alt"]))
    XCTAssertFalse(InputMath.keepKey("Space", mods: ["alt"]))
    XCTAssertTrue(InputMath.keepKey("L", mods: ["alt", "cmd"]))
    XCTAssertTrue(InputMath.keepKey("K", mods: ["ctrl", "alt"]))
    XCTAssertTrue(InputMath.keepKey("F5", mods: ["alt"]))
    XCTAssertTrue(InputMath.keepKey("Esc", mods: ["alt"]))
    XCTAssertTrue(InputMath.keepKey("Left", mods: ["alt"]))
  }

  func testEscAndFunctionKeysAloneAreKept() {
    for key in ["Esc", "F1", "F5", "F12", "F24"] {
      XCTAssertTrue(InputMath.keepKey(key, mods: []), key)
    }
    for key in ["F", "F0", "F25", "F5x", "f5"] {
      XCTAssertFalse(InputMath.keepKey(key, mods: []), key)
    }
  }

  func testKeyCodesMapToNames() {
    XCTAssertEqual(InputMath.keyName(forKeyCode: 40), "K")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 18), "1")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 53), "Esc")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 36), "Enter")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 51), "Backspace")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 96), "F5")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 43), ",")
    XCTAssertEqual(InputMath.keyName(forKeyCode: 123), "Left")
    XCTAssertNil(InputMath.keyName(forKeyCode: 55))  // Command
    XCTAssertEqual(
      InputMath.mods(control: true, alt: true, shift: true, command: true),
      ["ctrl", "alt", "shift", "cmd"])
  }

  func testLayoutCharactersMapToNames() {
    XCTAssertEqual(InputMath.name(forBaseCharacter: "c"), "C")
    XCTAssertEqual(InputMath.name(forBaseCharacter: ","), ",")
    XCTAssertEqual(InputMath.name(forBaseCharacter: "5"), "5")
    XCTAssertNil(InputMath.name(forBaseCharacter: "ج"))  // non-Latin layout
    XCTAssertNil(InputMath.name(forBaseCharacter: " "))
    XCTAssertNil(InputMath.name(forBaseCharacter: "\u{1b}"))
    XCTAssertNil(InputMath.name(forBaseCharacter: "ab"))
    // Whatever layout is active, a letter key gives a one-character name.
    XCTAssertEqual(InputMath.layoutKeyName(forKeyCode: 53), "Esc")
    XCTAssertEqual(InputMath.layoutKeyName(forKeyCode: 96), "F5")
    XCTAssertEqual(InputMath.layoutKeyName(forKeyCode: 8 + 100), nil)
    XCTAssertEqual(InputMath.layoutKeyName(forKeyCode: 8)?.count, 1)
  }

  func testButtonMapping() {
    XCTAssertEqual(InputMath.button(for: .leftMouseDown), 0)
    XCTAssertEqual(InputMath.button(for: .rightMouseDown), 1)
    XCTAssertEqual(InputMath.button(for: .otherMouseDown), 2)
  }

  func testCursorClassifierDistinguishesSystemCursors() {
    let c = CursorClassifier()
    XCTAssertEqual(c.classify(NSCursor.arrow), "arrow")
    XCTAssertEqual(c.classify(NSCursor.iBeam), "iBeam")
    XCTAssertEqual(c.classify(NSCursor.pointingHand), "pointingHand")
  }

  private func tempPath() -> String {
    NSTemporaryDirectory() + "cursor-\(UUID().uuidString).ndjson"
  }

  func testTIsRelativeToFirstFrame() throws {
    let path = tempPath()
    defer { try? FileManager.default.removeItem(atPath: path) }
    let file = try CursorTrackFile(path: path)
    file.sample(hostTime: 99.5, x: 0.1, y: 0.1, kind: "arrow")  // before the first frame
    file.click(hostTime: 99.9, x: 0.2, y: 0.2, button: 1)  // before the first frame
    file.sample(hostTime: 100.25, x: 0.3, y: 0.3, kind: "pointingHand")  // early, after
    file.flush()
    XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "")
    file.setFirstFrame(100)
    file.setFirstFrame(50)  // ignored
    file.sample(hostTime: 100.008333, x: 0.5, y: 0.25, kind: "iBeam")
    file.click(hostTime: 101, x: 0.1, y: 0.9, button: 0)
    file.sample(hostTime: 99, x: 0.4, y: 0.4, kind: "arrow")  // late but before: dropped
    file.close()
    XCTAssertEqual(
      try String(contentsOfFile: path, encoding: .utf8),
      #"{"t":0.250000,"x":0.300000,"y":0.300000,"k":"pointingHand"}"# + "\n"
        + #"{"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}"# + "\n"
        + #"{"t":1.000000,"x":0.100000,"y":0.900000,"b":0}"# + "\n")
    XCTAssertEqual(file.samples, 2)
    XCTAssertEqual(file.clicks, 1)
  }

  func testTrackerSamplesAfterTheFirstFrame() throws {
    let path = tempPath()
    defer { try? FileManager.default.removeItem(atPath: path) }
    let tracker = try CursorTracker(path: path, displayID: CGMainDisplayID())
    tracker.start(ownClicks: true)
    tracker.setFirstFrame(CACurrentMediaTime())
    RunLoop.main.run(until: Date().addingTimeInterval(0.3))
    let counts = tracker.stop()
    // ~36 at 120 Hz; timers on a busy machine fire late.
    XCTAssertGreaterThan(counts.samples, 10)
    let lines = try String(contentsOfFile: path, encoding: .utf8).split(separator: "\n")
    XCTAssertEqual(lines.count, counts.samples + counts.clicks)
    let first = try JSONSerialization.jsonObject(with: Data(lines[0].utf8)) as! [String: Any]
    XCTAssertLessThan(first["t"] as! Double, 0.1)
    XCTAssertGreaterThanOrEqual(first["t"] as! Double, 0)
  }

  // MARK: - Pauses (PauseTimeline.swift)

  private func t(_ s: Double) -> CMTime { CMTime(seconds: s, preferredTimescale: 1_000_000) }

  func testPauseAndResumeToggleOnce() {
    let p = PauseTimeline()
    XCTAssertFalse(p.isPaused)
    XCTAssertFalse(p.resume(at: t(1)))
    XCTAssertTrue(p.pause(at: t(1)))
    XCTAssertFalse(p.pause(at: t(1.5)))
    XCTAssertTrue(p.isPaused)
    XCTAssertTrue(p.resume(at: t(2)))
    XCTAssertFalse(p.isPaused)
  }

  func testShiftedSkipsPauses() {
    let p = PauseTimeline()
    p.pause(at: t(12))
    p.resume(at: t(15))
    p.pause(at: t(20))
    p.resume(at: t(21))
    let first = t(10)
    XCTAssertEqual(p.shifted(t(11), since: first), t(11))
    XCTAssertNil(p.shifted(t(12), since: first))
    XCTAssertNil(p.shifted(t(14.9), since: first))
    XCTAssertEqual(p.shifted(t(15), since: first), t(12))
    XCTAssertNil(p.shifted(t(20.5), since: first))
    XCTAssertEqual(p.shifted(t(22), since: first), t(18))
    XCTAssertEqual(p.paused(from: first, to: t(30)), t(4))
  }

  func testAnOpenPauseCountsUpToTheEnd() {
    let p = PauseTimeline()
    p.pause(at: t(5))
    XCTAssertTrue(p.isPaused(at: t(100)))
    XCTAssertEqual(p.paused(from: t(0), to: t(7)), t(2))
  }

  func testRetimeMovesEveryTimestampBack() throws {
    var timing = CMSampleTimingInfo(
      duration: t(0.5), presentationTimeStamp: t(10), decodeTimeStamp: .invalid)
    var sample: CMSampleBuffer?
    XCTAssertEqual(
      CMSampleBufferCreateReady(
        allocator: nil, dataBuffer: nil, formatDescription: nil, sampleCount: 1,
        sampleTimingEntryCount: 1, sampleTimingArray: &timing, sampleSizeEntryCount: 0,
        sampleSizeArray: nil, sampleBufferOut: &sample), noErr)
    let moved = try XCTUnwrap(PauseTimeline.retime(sample!, by: t(3)))
    XCTAssertEqual(CMSampleBufferGetPresentationTimeStamp(moved), t(7))
    XCTAssertEqual(CMSampleBufferGetDuration(moved), t(0.5))
    XCTAssertTrue(PauseTimeline.retime(sample!, by: .zero) === sample!)
  }

  func testCursorEventsInPausesDropAndLaterOnesMoveBack() throws {
    let path = tempPath()
    defer { try? FileManager.default.removeItem(atPath: path) }
    let pauses = PauseTimeline()
    let file = try CursorTrackFile(path: path)
    file.pauses = pauses
    file.setFirstFrame(100)
    file.sample(hostTime: 100.5, x: 0.1, y: 0.1, kind: "arrow")
    pauses.pause(at: t(101))
    file.click(hostTime: 101.5, x: 0.2, y: 0.2, button: 0)  // paused: dropped
    pauses.resume(at: t(103))
    file.sample(hostTime: 103.25, x: 0.3, y: 0.3, kind: "iBeam")
    file.close()
    XCTAssertEqual(
      try String(contentsOfFile: path, encoding: .utf8),
      #"{"t":0.500000,"x":0.100000,"y":0.100000,"k":"arrow"}"# + "\n"
        + #"{"t":1.250000,"x":0.300000,"y":0.300000,"k":"iBeam"}"# + "\n")
  }

  func testTrackerRejectsAnUnknownDisplay() {
    XCTAssertThrowsError(try CursorTracker(path: tempPath(), displayID: 0xdead_beef))
  }
}

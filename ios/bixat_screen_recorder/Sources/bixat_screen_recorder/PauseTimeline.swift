import CoreMedia
import Foundation

/// The pauses of one recording, as host-clock intervals (the clock of the
/// sample buffers' presentation times). The capture keeps running while
/// paused: samples captured inside a pause are dropped and later ones move
/// back by the time paused, so the file has no gap and every track shifts
/// by the same amount. Thread-safe.
///
/// The same file is in the iOS and macOS plugins; keep them identical.
final class PauseTimeline {
    private let lock = NSLock()
    /// Oldest first; `end` is nil while the pause goes on.
    private var intervals: [(start: CMTime, end: CMTime?)] = []

    static func hostNow() -> CMTime { CMClockGetTime(CMClockGetHostTimeClock()) }

    var isPaused: Bool {
        lock.lock()
        defer { lock.unlock() }
        return intervals.last.map { $0.end == nil } ?? false
    }

    /// Starts a pause at `now`. Returns false when already paused.
    @discardableResult
    func pause(at now: CMTime = PauseTimeline.hostNow()) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if let last = intervals.last, last.end == nil { return false }
        intervals.append((now, nil))
        return true
    }

    /// Ends the current pause at `now`. Returns false when not paused.
    @discardableResult
    func resume(at now: CMTime = PauseTimeline.hostNow()) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard let last = intervals.last, last.end == nil else { return false }
        intervals[intervals.count - 1].end = CMTimeMaximum(now, last.start)
        return true
    }

    /// Whether something captured at `t` falls in a pause.
    func isPaused(at t: CMTime) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return intervals.contains { t >= $0.start && ($0.end.map { t < $0 } ?? true) }
    }

    /// Time spent paused between `from` and `to` (a pause still going on
    /// counts up to `to`).
    func paused(from: CMTime, to: CMTime) -> CMTime {
        lock.lock()
        defer { lock.unlock() }
        var total = CMTime.zero
        guard to > from else { return total }
        for (start, end) in intervals {
            let s = CMTimeMaximum(start, from)
            let e = CMTimeMinimum(end ?? to, to)
            if e > s { total = CMTimeAdd(total, CMTimeSubtract(e, s)) }
        }
        return total
    }

    /// `t` moved back by the pauses since `first`; nil when `t` is inside a
    /// pause.
    func shifted(_ t: CMTime, since first: CMTime) -> CMTime? {
        if isPaused(at: t) { return nil }
        return CMTimeSubtract(t, paused(from: first, to: t))
    }

    /// Seconds-based `shifted` for the cursor track: video time of host time
    /// `t` (seconds) when the first frame was at `first` (seconds).
    func mediaTime(_ t: Double, first: Double) -> Double? {
        let scale: Int32 = 1_000_000_000
        let host = CMTime(seconds: t, preferredTimescale: scale)
        let start = CMTime(seconds: first, preferredTimescale: scale)
        guard t >= first, let s = shifted(host, since: start) else { return nil }
        return CMTimeGetSeconds(CMTimeSubtract(s, start))
    }

    /// `sample` with every timestamp moved back by `offset`; `sample` itself
    /// when `offset` is zero, nil if the copy fails.
    static func retime(_ sample: CMSampleBuffer, by offset: CMTime) -> CMSampleBuffer? {
        guard offset > .zero else { return sample }
        var count: CMItemCount = 0
        guard
            CMSampleBufferGetSampleTimingInfoArray(
                sample, entryCount: 0, arrayToFill: nil, entriesNeededOut: &count) == noErr,
            count > 0
        else { return nil }
        var timing = [CMSampleTimingInfo](repeating: CMSampleTimingInfo(), count: count)
        guard
            CMSampleBufferGetSampleTimingInfoArray(
                sample, entryCount: count, arrayToFill: &timing, entriesNeededOut: &count)
                == noErr
        else { return nil }
        for i in timing.indices {
            if timing[i].presentationTimeStamp.isValid {
                timing[i].presentationTimeStamp =
                    CMTimeSubtract(timing[i].presentationTimeStamp, offset)
            }
            if timing[i].decodeTimeStamp.isValid {
                timing[i].decodeTimeStamp = CMTimeSubtract(timing[i].decodeTimeStamp, offset)
            }
        }
        var out: CMSampleBuffer?
        guard
            CMSampleBufferCreateCopyWithNewTiming(
                allocator: kCFAllocatorDefault, sampleBuffer: sample,
                sampleTimingEntryCount: count, sampleTimingArray: &timing,
                sampleBufferOut: &out) == noErr
        else { return nil }
        return out
    }
}

import Atomics
import Dispatch

/// Samples on their way from the audio thread to the thread that converts them: one writer, one
/// reader, all memory taken up front. A block that doesn't fit is left out whole and counted, so
/// the reader never sees samples half overwritten.
final class MicrophoneSampleRing: @unchecked Sendable {
    let channelCount: Int
    let capacity: Int
    private let storage: UnsafeMutablePointer<Float>
    private let mask: Int
    /// Frames ever written and ever read; their difference is what waits.
    private let written = ManagedAtomic<Int>(0)
    private let taken = ManagedAtomic<Int>(0)
    private let lost = ManagedAtomic<Int>(0)
    private let failedRenders = ManagedAtomic<Int>(0)
    private let arrivals = DispatchSemaphore(value: 0)

    /// `minimumFrames` is rounded up to a power of two.
    init(channelCount: Int, minimumFrames: Int) {
        precondition(channelCount > 0 && minimumFrames > 0)
        var frames = 1
        while frames < minimumFrames { frames *= 2 }
        self.channelCount = channelCount
        capacity = frames
        mask = frames - 1
        storage = .allocate(capacity: frames * channelCount)
        storage.initialize(repeating: 0, count: frames * channelCount)
    }

    deinit { storage.deallocate() }

    var waitingFrames: Int { written.load(ordering: .acquiring) - taken.load(ordering: .acquiring) }
    var lostFrames: Int { lost.load(ordering: .relaxed) }
    var renderFailures: Int { failedRenders.load(ordering: .relaxed) }

    // MARK: - Audio thread: nothing here allocates, locks or waits

    /// `channels` holds `channelCount` pointers, each to `frames` samples.
    func write(_ channels: UnsafePointer<UnsafeMutablePointer<Float>>, frames: Int) {
        let end = written.load(ordering: .relaxed)
        guard frames <= capacity - (end - taken.load(ordering: .acquiring)) else {
            noteLost(frames)
            return
        }
        for channel in 0..<channelCount {
            let source = channels[channel]
            for frame in 0..<frames {
                storage[((end + frame) & mask) * channelCount + channel] = source[frame]
            }
        }
        written.store(end + frames, ordering: .releasing)
        arrivals.signal()
    }

    func noteLost(_ frames: Int) {
        lost.wrappingIncrement(by: frames, ordering: .relaxed)
        arrivals.signal()
    }

    func noteRenderFailure() {
        failedRenders.wrappingIncrement(ordering: .relaxed)
        arrivals.signal()
    }

    // MARK: - Reading thread

    /// Moves up to `limit` frames into `mono`, each the average of its channels.
    func readMono(into mono: UnsafeMutablePointer<Float>, limit: Int) -> Int {
        let start = taken.load(ordering: .relaxed)
        let frames = min(limit, written.load(ordering: .acquiring) - start)
        guard frames > 0 else { return 0 }
        let share = 1 / Float(channelCount)
        for frame in 0..<frames {
            let first = ((start + frame) & mask) * channelCount
            var sum: Float = 0
            for channel in 0..<channelCount { sum += storage[first + channel] }
            mono[frame] = sum * share
        }
        taken.store(start + frames, ordering: .releasing)
        return frames
    }

    /// Returns after a write, a loss, a failed render or `wake`.
    func waitForArrival() { arrivals.wait() }

    func wake() { arrivals.signal() }
}

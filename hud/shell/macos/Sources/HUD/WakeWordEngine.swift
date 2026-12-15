import Foundation

/// What an engine reports about its current listen.
enum WakeWordEngineEvent: Equatable {
    /// "Hey JT" was heard. It ended `triggerEnd` seconds into the listen's audio; `commandHeard`
    /// when words after it were heard as well.
    case heard(triggerEnd: TimeInterval, commandHeard: Bool)
    /// Speech Recognition isn't allowed for JT.
    case notAllowed
    /// Speech can't be recognized on this Mac itself.
    case notOnDevice
    /// The listen ended by itself: after a final result, or, when `failed`, with an error.
    case ended(failed: Bool)
}

/// The one seam for what hears "Hey JT" in the microphone's audio, on the Mac only: Apple's
/// on-device recognizer, or another engine put in its place. `WakeWordListener` owns the rest:
/// when to listen, the turn, restarts and problems.
@MainActor
protocol WakeWordEngine: AnyObject {
    /// Starts a fresh listen: audio given before is forgotten, and nothing more is reported
    /// for an earlier listen. An engine that can tell at once that it can't listen reports it
    /// before `start` returns; other reports arrive on the main actor until `stop`.
    func start(report: @escaping @MainActor (WakeWordEngineEvent) -> Void)
    /// The listen's next audio: push to talk's 24 kHz mono PCM16 frames, in order.
    func append(_ frame: RealtimeTalkAudioFrame)
    /// Ends the listen; nothing more is reported for it. Safe at any time, also from a report.
    func stop()
}

/// Time for the wake word, so tests can drive it.
@MainActor
protocol WakeWordClock: AnyObject {
    /// Seconds on a clock that only moves forward.
    var now: TimeInterval { get }
    /// Runs `action` after `delay` seconds, unless the timer is cancelled first.
    func schedule(after delay: TimeInterval, _ action: @escaping @MainActor () -> Void) -> WakeWordTimer
}

protocol WakeWordTimer: AnyObject {
    func cancel()
}

/// The clock the shell runs on.
@MainActor
final class SystemWakeWordClock: WakeWordClock {
    var now: TimeInterval { ProcessInfo.processInfo.systemUptime }

    func schedule(after delay: TimeInterval, _ action: @escaping @MainActor () -> Void) -> WakeWordTimer {
        TaskTimer(task: Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(max(0, delay) * 1_000_000_000))
            guard !Task.isCancelled else { return }
            action()
        })
    }

    private final class TaskTimer: WakeWordTimer {
        private let task: Task<Void, Never>

        init(task: Task<Void, Never>) {
            self.task = task
        }

        func cancel() {
            task.cancel()
        }
    }
}

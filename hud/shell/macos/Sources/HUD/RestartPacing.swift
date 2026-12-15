import Foundation

/// JT's rule for starting a failed microphone capture or wake-word listen again: soon after a
/// first failure, later after a second, and not after a third in a row. One that ran for
/// `stableSeconds` before it failed counts as a first failure again.
enum RestartPacing {
    static let stableSeconds: TimeInterval = 30
    static let delays: [TimeInterval] = [0.5, 2]

    /// The failure's place in a run of rapid failures.
    static func attempt(previousRapidFailures: Int, activeDuration: TimeInterval) -> Int {
        activeDuration >= stableSeconds ? 1 : previousRapidFailures + 1
    }

    /// Seconds to wait before trying again, or nil to give up.
    static func delay(attempt: Int) -> TimeInterval? {
        guard attempt > 0, attempt <= delays.count else { return nil }
        return delays[attempt - 1]
    }
}

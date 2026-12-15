import Foundation

/// Serializes compound browser actions before either route acquires an input
/// lease. This prevents our own concurrent navigations from interleaving tabs,
/// address writes and Return. Unrelated browser processes remain independent.
package enum BrowserActionCoordinator {
    private static let slots = Slots()

    package static func withProcess<T>(_ pid: Int32, operation: () async throws -> T) async throws -> T {
        let deadline = ContinuousClock.now.advanced(by: .seconds(5))
        while !slots.acquire(pid) {
            try Task.checkCancellation()
            guard ContinuousClock.now < deadline else {
                throw ComputerUseError.stateUnavailable("Another browser action is still using this process; no input was sent.")
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        defer { slots.release(pid) }
        try Task.checkCancellation()
        return try await operation()
    }

    private final class Slots: @unchecked Sendable {
        private let lock = NSLock()
        private var active: Set<Int32> = []
        func acquire(_ pid: Int32) -> Bool { lock.withLock { active.insert(pid).inserted } }
        func release(_ pid: Int32) { _ = lock.withLock { active.remove(pid) } }
    }
}

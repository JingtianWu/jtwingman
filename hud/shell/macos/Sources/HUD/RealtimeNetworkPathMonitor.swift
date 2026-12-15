import Foundation
import Network

/// Only an unsatisfied path rules out a connection attempt: a path that requires a
/// connection is brought up by the attempt itself.
enum RealtimeNetworkPathStatus: Sendable {
    case satisfied
    case unsatisfied
    case requiresConnection

    init(_ status: NWPath.Status) {
        self = switch status {
        case .satisfied: .satisfied
        case .requiresConnection: .requiresConnection
        case .unsatisfied: .unsatisfied
        @unknown default: .unsatisfied
        }
    }
}

final class RealtimeNetworkPathMonitor: @unchecked Sendable {
    private let lock = NSLock()
    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(
        label: "jt.network-path"
    )
    private var status = RealtimeNetworkPathStatus.unsatisfied
    private var continuations: [UUID: AsyncStream<RealtimeNetworkPathStatus>.Continuation] = [:]

    init() {
        monitor.pathUpdateHandler = { [weak self] path in
            self?.publish(RealtimeNetworkPathStatus(path.status))
        }
        monitor.start(queue: queue)
    }

    deinit {
        monitor.cancel()
    }

    func statusUpdates() -> AsyncStream<RealtimeNetworkPathStatus> {
        let identifier = UUID()
        return AsyncStream { continuation in
            continuation.onTermination = { [weak self] _ in
                self?.queue.async { [weak self] in
                    self?.removeContinuation(identifier)
                }
            }
            lock.lock()
            continuations[identifier] = continuation
            continuation.yield(status)
            lock.unlock()
        }
    }

    private func publish(_ status: RealtimeNetworkPathStatus) {
        lock.lock()
        self.status = status
        for continuation in continuations.values {
            continuation.yield(status)
        }
        lock.unlock()
    }

    private func removeContinuation(_ identifier: UUID) {
        lock.lock()
        continuations.removeValue(forKey: identifier)
        lock.unlock()
    }
}

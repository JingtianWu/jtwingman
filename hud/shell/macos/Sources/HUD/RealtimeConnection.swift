import Foundation

/// What the connection means for the user; Retry is offered only when it can act.
enum RealtimeConnectionState: Equatable {
    case connecting
    case connected
    case reconnecting(RealtimeReconnectCause)
    case waitingForNetwork
    /// The provider ended the session for idleness: voice rests, with no retry, until the user
    /// next talks or types.
    case dormant
    case failed(message: String, retry: Bool)
}

enum RealtimeReconnectCause: String {
    case disconnected
    case playback
}

/// What a backend realtime error means for recovery.
enum RealtimeErrorKind: String {
    case transient
    case playback
    case permanent
    /// The provider ended the session because nothing happened in it for too long.
    case idle
}

struct RealtimeRequestError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// Sends the connection's requests to the backend and shows its state.
@MainActor
protocol RealtimeConnectionHost: AnyObject {
    /// Sends `thread/voice/start` now; `reply` gets the backend's rejection, if any.
    func sendRealtimeStart(threadId: String, sessionId: String, reply: @escaping (Error?) -> Void)
    /// Sends `thread/voice/stop` now; `reply` gets the backend's rejection, if any.
    func sendRealtimeStop(threadId: String, reply: @escaping (Error?) -> Void)
    func connectionChanged(threadId: String, state: RealtimeConnectionState)
    /// A conversation's voice session ended: what it took and did not record yet is lost.
    func voiceEnded(threadId: String)
}

/// Owns the voice session of the conversation the page chose: its starts, its startup deadline
/// and its recovery. It runs in the shell, so it keeps time while the page is hidden.
@MainActor
final class RealtimeConnection {
    static let restartDelaysNanoseconds: [UInt64] = [0, 500_000_000, 2_000_000_000]
    static let stableSessionSeconds: TimeInterval = 30
    /// A start that has not become ready by then fails, so recovery can try again.
    static let startupReadyTimeoutNanoseconds: UInt64 = 12_000_000_000
    static let startupTimeoutMessage = "Voice did not become ready in time."

    private struct Attempt {
        let threadId: String
        let id: String
        var startedAt: Date?
    }

    weak var host: RealtimeConnectionHost?
    private let sleep: @MainActor (UInt64) async throws -> Void
    private let now: () -> Date
    private let newSessionId: () -> String

    private var wanted: String?
    private var attempt: Attempt?
    /// The conversation voice was started on, connected or reconnecting, until its stop is sent.
    private(set) var voiceThread: String?
    private var generation = 0
    private var failures = 0
    private var retryTask: Task<Void, Never>?
    private var deadlineTask: Task<Void, Never>?
    private var stopsInFlight = 0
    private var stopWaiters: [CheckedContinuation<Void, Never>] = []
    private var network = RealtimeNetworkPathStatus.unsatisfied
    private var reconnecting: RealtimeReconnectCause?
    /// Recovery gave up, or reconnecting cannot repair the error.
    private var failure: (message: String, permanent: Bool)?
    /// The provider ended the session for idleness; only a wake (`retry`) starts voice again.
    private(set) var dormant = false

    init(
        sleep: @escaping @MainActor (UInt64) async throws -> Void = { try await Task.sleep(nanoseconds: $0) },
        now: @escaping () -> Date = Date.init,
        newSessionId: @escaping () -> String = { UUID().uuidString.lowercased() }
    ) {
        self.sleep = sleep
        self.now = now
        self.newSessionId = newSessionId
    }

    /// True for the backend session of the current attempt; other sessions' events are stale.
    func owns(sessionId: String?, threadId: String?) -> Bool {
        guard let attempt else { return false }
        return sessionId == attempt.id && threadId == attempt.threadId
    }

    /// Voice on for `threadId`, once the page has opened it and confirmed its settings. Voice on
    /// another conversation is stopped first. For the same conversation it only tries again when
    /// nothing is running or scheduled, and voice is not resting.
    func turnOn(_ threadId: String) {
        if threadId == wanted {
            if attempt == nil, retryTask == nil, !dormant { retry() }
            return
        }
        leave()
        wanted = threadId
        start(threadId, generation)
    }

    /// Voice is no longer wanted: its session is stopped and recovery is cancelled.
    func leave() {
        let threadId = voiceThread
        voiceThread = nil
        generation += 1
        wanted = nil
        endAttempt()
        failures = 0
        reconnecting = nil
        failure = nil
        dormant = false
        cancelRetry()
        if let threadId { stop(threadId) }
    }

    /// The backend restarted: nothing it knew is current, and no reply will come.
    func reset() {
        voiceThread = nil
        generation += 1
        wanted = nil
        endAttempt()
        failures = 0
        reconnecting = nil
        failure = nil
        dormant = false
        cancelRetry()
        stopsInFlight = 0
        let waiters = stopWaiters
        stopWaiters = []
        waiters.forEach { $0.resume() }
    }

    /// The user asked to try again, or asked for voice while it rests: a talk press, the wake
    /// word or a typed message wakes it.
    func retry() {
        guard let wanted, attempt == nil else { return }
        cancelRetry()
        failures = 0
        dormant = false
        start(wanted, generation)
    }

    /// A connection event from the backend; false when it belongs to an attempt that is over.
    @discardableResult
    func apply(event: String, params: [String: Any]?) -> Bool {
        guard var attempt, owns(sessionId: params?["voiceSessionId"] as? String,
                                threadId: params?["threadId"] as? String)
        else { return false }
        switch event {
        case "ready":
            attempt.startedAt = now()
            self.attempt = attempt
            reconnecting = nil
            failure = nil
        case "error":
            let kind = (params?["kind"] as? String).flatMap(RealtimeErrorKind.init(rawValue:)) ?? .transient
            connectionEnded(params?["message"] as? String ?? "Voice connection failed", kind)
        case "close":
            if params?["reason"] as? String == "requested" {
                endAttempt()
            } else {
                connectionEnded("Voice connection closed", .transient)
            }
        default:
            return true
        }
        publish()
        return true
    }

    func networkChanged(_ status: RealtimeNetworkPathStatus) {
        guard status != network else { return }
        let improved = Self.rank(status) > Self.rank(network)
        network = status
        // A path that degrades but still accepts attempts keeps any scheduled retry.
        if improved || !canAttempt {
            cancelRetry()
            // A resting session waits for the user, not for the network.
            if improved, wanted != nil, attempt == nil, failure?.permanent != true, !dormant {
                failures = 0
                scheduleRetry("Voice connection closed")
            }
        }
        publish()
    }

    /// A path that requires a connection is brought up by the attempt itself.
    private static func rank(_ status: RealtimeNetworkPathStatus) -> Int {
        switch status {
        case .unsatisfied: 0
        case .requiresConnection: 1
        case .satisfied: 2
        }
    }

    private var canAttempt: Bool { network != .unsatisfied }

    private func publish() {
        guard let wanted else { return }
        let state: RealtimeConnectionState
        if attempt?.startedAt != nil {
            state = .connected
        } else if dormant {
            state = .dormant
        } else if let failure, failure.permanent {
            state = .failed(message: failure.message, retry: canAttempt)
        } else if !canAttempt {
            // Recovery resumes by itself when the network returns.
            state = .waitingForNetwork
        } else if let failure {
            state = .failed(message: failure.message, retry: true)
        } else if let reconnecting {
            state = .reconnecting(reconnecting)
        } else {
            state = .connecting
        }
        host?.connectionChanged(threadId: wanted, state: state)
    }

    private func start(_ threadId: String, _ generation: Int) {
        guard canAttempt else {
            publish()
            return
        }
        let attempt = Attempt(threadId: threadId, id: newSessionId(), startedAt: nil)
        self.attempt = attempt
        voiceThread = threadId
        failure = nil
        publish()
        Task { await send(attempt, generation) }
    }

    private func send(_ attempt: Attempt, _ generation: Int) async {
        let threadId = attempt.threadId
        // A start never overtakes a stop still in flight.
        await stopsSettled()
        guard generation == self.generation, self.attempt?.id == attempt.id else { return }
        do {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                guard let host else { return continuation.resume() }
                host.sendRealtimeStart(threadId: threadId, sessionId: attempt.id) { error in
                    if let error { continuation.resume(throwing: error) } else { continuation.resume() }
                }
            }
            guard generation == self.generation, self.attempt?.id == attempt.id else { return }
            deadlineTask = Task { [weak self, sleep] in
                do {
                    try await sleep(Self.startupReadyTimeoutNanoseconds)
                } catch {
                    return
                }
                guard !Task.isCancelled else { return }
                self?.startupTimedOut(attempt.id, generation)
            }
        } catch {
            guard generation == self.generation, self.attempt?.id == attempt.id else { return }
            connectionEnded(error.localizedDescription, .transient)
            publish()
        }
    }

    private func startupTimedOut(_ attemptId: String, _ generation: Int) {
        guard generation == self.generation, let attempt, attempt.id == attemptId, attempt.startedAt == nil
        else { return }
        // The stalled start is stopped first; a retry's start waits for the stop.
        stop(attempt.threadId)
        connectionEnded(Self.startupTimeoutMessage, .transient)
        publish()
    }

    private func connectionEnded(_ message: String, _ kind: RealtimeErrorKind) {
        if let startedAt = attempt?.startedAt,
           now().timeIntervalSince(startedAt) >= Self.stableSessionSeconds
        {
            failures = 0
        }
        if let attempt { host?.voiceEnded(threadId: attempt.threadId) }
        endAttempt()
        if kind == .permanent {
            failure = (message, true)
            return
        }
        // The provider ended the call: no retry; the next demand reopens it.
        if kind == .idle {
            reconnecting = nil
            failure = nil
            dormant = true
            return
        }
        reconnecting = kind == .playback ? .playback : .disconnected
        scheduleRetry(message)
    }

    private func scheduleRetry(_ message: String) {
        guard wanted != nil, retryTask == nil, canAttempt else { return }
        guard failures < Self.restartDelaysNanoseconds.count else {
            failure = (message, false)
            return
        }
        let delay = Self.restartDelaysNanoseconds[failures]
        failure = nil
        let generation = self.generation
        retryTask = Task { [weak self, sleep] in
            do {
                try await sleep(delay)
            } catch {
                return
            }
            guard !Task.isCancelled, let self else { return }
            self.retryTask = nil
            guard generation == self.generation, let wanted = self.wanted, self.canAttempt, self.attempt == nil
            else { return }
            self.failures += 1
            self.start(wanted, generation)
        }
    }

    private func stop(_ threadId: String) {
        stopsInFlight += 1
        host?.sendRealtimeStop(threadId: threadId) { [weak self] error in
            if let error { log("voice stop was rejected: \(error.localizedDescription)") }
            self?.stopFinished()
        }
    }

    private func stopFinished() {
        guard stopsInFlight > 0 else { return }
        stopsInFlight -= 1
        guard stopsInFlight == 0 else { return }
        let waiters = stopWaiters
        stopWaiters = []
        waiters.forEach { $0.resume() }
    }

    private func stopsSettled() async {
        guard stopsInFlight > 0 else { return }
        await withCheckedContinuation { stopWaiters.append($0) }
    }

    private func endAttempt() {
        attempt = nil
        deadlineTask?.cancel()
        deadlineTask = nil
    }

    private func cancelRetry() {
        retryTask?.cancel()
        retryTask = nil
    }
}

/// The page's copy of a connection state, as `{ threadId, state: { kind, … } }`.
struct HudConnectionUpdate: Encodable, Equatable {
    let threadId: String
    let state: RealtimeConnectionState

    private enum Keys: String, CodingKey { case threadId, state }
    private enum StateKeys: String, CodingKey { case kind, threadId, cause, message, retry }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: Keys.self)
        try container.encode(threadId, forKey: .threadId)
        var state = container.nestedContainer(keyedBy: StateKeys.self, forKey: .state)
        switch self.state {
        case .connecting:
            try state.encode("connecting", forKey: .kind)
        case .connected:
            try state.encode("connected", forKey: .kind)
            try state.encode(threadId, forKey: .threadId)
        case let .reconnecting(cause):
            try state.encode("reconnecting", forKey: .kind)
            try state.encode(cause.rawValue, forKey: .cause)
        case .waitingForNetwork:
            try state.encode("waitingForNetwork", forKey: .kind)
        case .dormant:
            try state.encode("dormant", forKey: .kind)
        case let .failed(message, retry):
            try state.encode("failed", forKey: .kind)
            try state.encode(message, forKey: .message)
            try state.encode(retry, forKey: .retry)
        }
    }
}

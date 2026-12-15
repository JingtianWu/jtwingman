import XCTest
@testable import HUD

@MainActor
final class RealtimeConnectionTests: XCTestCase {
    private enum Call: Equatable {
        case start(String, String)
        case stop(String)
    }

    /// Time that moves only when a test advances it.
    @MainActor
    private final class Clock {
        private(set) var elapsed: UInt64 = 0
        private var sleepers: [(due: UInt64, continuation: CheckedContinuation<Void, Error>)] = []

        var now: Date { Date(timeIntervalSince1970: Double(elapsed) / 1e9) }

        func sleep(_ nanoseconds: UInt64) async throws {
            try await withCheckedThrowingContinuation { sleepers.append((elapsed + nanoseconds, $0)) }
        }

        func advance(seconds: Double) async {
            let target = elapsed + UInt64(seconds * 1e9)
            await settle()
            while let index = sleepers.indices.filter({ sleepers[$0].due <= target })
                .min(by: { sleepers[$0].due < sleepers[$1].due })
            {
                let sleeper = sleepers.remove(at: index)
                elapsed = sleeper.due
                sleeper.continuation.resume()
                await settle()
            }
            elapsed = target
        }

        func settle() async {
            for _ in 0..<50 { await Task.yield() }
        }
    }

    private final class FakeHost: RealtimeConnectionHost {
        enum StartReply { case accept, reject(String), hold }
        var startReply = StartReply.accept
        var holdStops = false
        var calls: [Call] = []
        var states: [RealtimeConnectionState] = []
        var ended: [String] = []
        var heldStops: [(Error?) -> Void] = []

        func sendRealtimeStart(threadId: String, sessionId: String, reply: @escaping (Error?) -> Void) {
            calls.append(.start(threadId, sessionId))
            switch startReply {
            case .accept: reply(nil)
            case let .reject(message): reply(RealtimeRequestError(message: message))
            case .hold: break
            }
        }

        func sendRealtimeStop(threadId: String, reply: @escaping (Error?) -> Void) {
            calls.append(.stop(threadId))
            if holdStops { heldStops.append(reply) } else { reply(nil) }
        }

        func connectionChanged(threadId: String, state: RealtimeConnectionState) { states.append(state) }
        func voiceEnded(threadId: String) { ended.append(threadId) }

        var starts: [Call] { calls.filter { if case .start = $0 { true } else { false } } }
        var lastSession: String? {
            for call in calls.reversed() { if case let .start(_, session) = call { return session } }
            return nil
        }
    }

    private var clock: Clock!
    private var host: FakeHost!
    private var connection: RealtimeConnection!
    private var sessions = 0

    override func setUp() async throws {
        clock = Clock()
        host = FakeHost()
        sessions = 0
        connection = RealtimeConnection(
            sleep: { [unowned self] in try await self.clock.sleep($0) },
            now: { [unowned self] in self.clock.now },
            newSessionId: { [unowned self] in
                self.sessions += 1
                return "session-\(self.sessions)"
            })
        connection.host = host
        connection.networkChanged(.satisfied)
    }

    private func notify(_ method: String, _ params: [String: Any] = [:], session: String? = nil) -> Bool {
        var params = params
        params["threadId"] = "t1"
        params["voiceSessionId"] = session ?? host.lastSession
        return connection.apply(event: method, params: params)
    }

    private func turnOn(_ threadId: String) async {
        connection.turnOn(threadId)
        await clock.settle()
    }

    private func connected() async {
        await turnOn("t1")
        _ = notify("ready")
    }

    func testReconnectsADroppedSessionAtOnceWithANewSession() async {
        await connected()
        XCTAssertEqual(host.states.last, .connected)
        _ = notify("close", ["reason": "error"])
        XCTAssertEqual(host.states.last, .reconnecting(.disconnected))
        XCTAssertEqual(host.ended, ["t1"])
        await clock.advance(seconds: 0)
        XCTAssertEqual(host.starts, [.start("t1", "session-1"), .start("t1", "session-2")])
    }

    func testBacksOffThenGivesUpWithRetryAndRetryStartsAgain() async {
        await connected()
        host.startReply = .reject("Connection refused")
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        XCTAssertEqual(host.starts.count, 2)
        await clock.advance(seconds: 0.499)
        XCTAssertEqual(host.starts.count, 2)
        await clock.advance(seconds: 0.001)
        XCTAssertEqual(host.starts.count, 3)
        await clock.advance(seconds: 1.999)
        XCTAssertEqual(host.starts.count, 3)
        await clock.advance(seconds: 0.001)
        XCTAssertEqual(host.starts.count, 4)
        XCTAssertEqual(host.states.last, .failed(message: "Connection refused", retry: true))
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 4)

        host.startReply = .accept
        connection.retry()
        await clock.settle()
        _ = notify("ready")
        XCTAssertEqual(host.starts.count, 5)
        XCTAssertEqual(host.states.last, .connected)
    }

    func testASessionThatStayedUpThirtySecondsGetsTheFullRetryBudgetAgain() async {
        await connected()
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        _ = notify("ready")
        await clock.advance(seconds: 30)
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        XCTAssertEqual(host.starts.count, 3, "the first retry is immediate again")
    }

    func testAStartNotReadyInTwelveSecondsIsStoppedAndRetried() async {
        await turnOn("t1")
        await clock.advance(seconds: 11.999)
        XCTAssertEqual(host.calls, [.start("t1", "session-1")])
        await clock.advance(seconds: 0.001)
        XCTAssertEqual(host.calls, [.start("t1", "session-1"), .stop("t1"), .start("t1", "session-2")])
        XCTAssertFalse(
            notify("close", ["reason": "requested"], session: "session-1"),
            "the stalled session's close is stale")
        await clock.advance(seconds: 12 + 0.5 + 12 + 2 + 12)
        XCTAssertEqual(host.starts.count, 4)
        XCTAssertEqual(
            host.states.last, .failed(message: RealtimeConnection.startupTimeoutMessage, retry: true))
    }

    func testARetryAfterTheDeadlineWaitsForTheStop() async {
        await turnOn("t1")
        host.holdStops = true
        await clock.advance(seconds: 12)
        XCTAssertEqual(host.calls, [.start("t1", "session-1"), .stop("t1")])
        host.heldStops.removeFirst()(nil)
        await clock.settle()
        XCTAssertEqual(host.calls.last, .start("t1", "session-2"))
    }

    func testAReadyStartIsLeftAlone() async {
        await connected()
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.calls, [.start("t1", "session-1")])
        XCTAssertEqual(host.states.last, .connected)
    }

    func testLeavingCancelsTheDeadlineAndScheduledRecovery() async {
        await turnOn("t1")
        connection.leave()
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.calls, [.start("t1", "session-1"), .stop("t1")])

        await connected()
        _ = notify("close", ["reason": "error"])
        connection.leave()
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 2)
    }

    func testTurningVoiceOffRightAfterOnSendsNoStart() async {
        connection.turnOn("t1")
        connection.leave()
        await clock.advance(seconds: 60)
        XCTAssertFalse(host.calls.contains(.start("t1", "session-1")))
    }

    func testMovingStopsTheOldConversationBeforeStartingTheNext() async {
        await connected()
        host.holdStops = true
        await turnOn("t2")
        XCTAssertEqual(host.calls.last, .stop("t1"))
        host.heldStops.removeFirst()(nil)
        await clock.settle()
        XCTAssertEqual(host.calls.last, .start("t2", "session-2"))
        XCTAssertEqual(connection.voiceThread, "t2")
    }

    func testWaitsOfflineWithoutSpendingRetriesAndRecoversWhenTheNetworkReturns() async {
        await connected()
        connection.networkChanged(.unsatisfied)
        _ = notify("close", ["reason": "error"])
        XCTAssertEqual(host.states.last, .waitingForNetwork)
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 1)
        host.startReply = .reject("Connection refused")
        connection.networkChanged(.satisfied)
        await clock.advance(seconds: 2.5)
        XCTAssertEqual(host.starts.count, 4, "the whole budget is available after waiting offline")
    }

    func testAPathThatRequiresAConnectionStillAllowsAttempts() async {
        connection.networkChanged(.requiresConnection)
        await connected()
        XCTAssertEqual(host.states.last, .connected)
    }

    func testAScheduledRetrySurvivesAPathThatDegradesButAcceptsAttempts() async {
        await connected()
        host.startReply = .reject("Connection refused")
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        connection.networkChanged(.requiresConnection)
        await clock.advance(seconds: 0.5)
        XCTAssertEqual(host.starts.count, 3)
    }

    func testPermanentErrorsAreNotRetried() async {
        await connected()
        _ = notify("error", ["message": "Incorrect API key provided", "kind": "permanent"])
        XCTAssertEqual(host.states.last, .failed(message: "Incorrect API key provided", retry: true))
        connection.networkChanged(.unsatisfied)
        XCTAssertEqual(host.states.last, .failed(message: "Incorrect API key provided", retry: false))
        connection.networkChanged(.satisfied)
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 1)
    }

    func testAPlaybackFailureReconnectsWithItsCause() async {
        await connected()
        _ = notify("error", ["message": "Audio playback failed", "kind": "playback"])
        XCTAssertEqual(host.states.last, .reconnecting(.playback))
    }

    func testAnIdleEndIsNotRetriedAndReadsDormant() async {
        await connected()
        await clock.advance(seconds: 300)
        _ = notify("error", ["message": "no user input was received for 300 seconds", "kind": "idle"])
        XCTAssertEqual(host.states.last, .dormant)
        XCTAssertEqual(host.ended, ["t1"], "what the ended session took is lost, as for any end")
        // The close that follows the provider's error belongs to the ended attempt.
        XCTAssertFalse(notify("close", ["reason": "error"]))
        await clock.advance(seconds: 3600)
        XCTAssertEqual(host.starts.count, 1)
        XCTAssertEqual(host.states.last, .dormant)
    }

    func testANetworkChangeDoesNotWakeADormantSession() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        connection.networkChanged(.unsatisfied)
        XCTAssertEqual(host.states.last, .dormant, "a resting session is not waiting for anything")
        connection.networkChanged(.satisfied)
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 1)
        XCTAssertEqual(host.states.last, .dormant)
    }

    func testReopeningTheSameConversationDoesNotWakeADormantSession() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        await turnOn("t1")
        await clock.advance(seconds: 60)
        XCTAssertEqual(host.starts.count, 1)
        XCTAssertEqual(host.states.last, .dormant)
    }

    func testRetryWakesADormantSession() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        XCTAssertTrue(connection.dormant)
        connection.retry()
        XCTAssertFalse(connection.dormant)
        XCTAssertEqual(host.states.last, .connecting)
        await clock.settle()
        XCTAssertEqual(host.starts, [.start("t1", "session-1"), .start("t1", "session-2")])
        _ = notify("ready")
        XCTAssertEqual(host.states.last, .connected)
    }

    func testAWakeWhileOfflineWaitsForTheNetworkAndThenConnects() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        connection.networkChanged(.unsatisfied)
        connection.retry()
        XCTAssertEqual(host.states.last, .waitingForNetwork)
        connection.networkChanged(.satisfied)
        await clock.advance(seconds: 0)
        XCTAssertEqual(host.starts.count, 2)
    }

    func testAWokenSessionThatFailsRecoversAsBefore() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        connection.retry()
        await clock.settle()
        _ = notify("close", ["reason": "error"])
        XCTAssertEqual(host.states.last, .reconnecting(.disconnected))
        await clock.advance(seconds: 0)
        XCTAssertEqual(host.starts.count, 3)
    }

    func testLeavingOrARestartEndsTheRest() async {
        await connected()
        _ = notify("error", ["message": "idle", "kind": "idle"])
        connection.leave()
        XCTAssertFalse(connection.dormant)
        await turnOn("t1")
        XCTAssertEqual(host.starts.count, 2, "voice turned on again starts at once")

        _ = notify("ready")
        _ = notify("error", ["message": "idle", "kind": "idle"])
        connection.reset()
        XCTAssertFalse(connection.dormant)
    }

    func testEventsFromAnEndedAttemptAreStale() async {
        await connected()
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        for method in ["ready", "close", "error"] {
            XCTAssertFalse(notify(method, ["reason": "error", "kind": "transient"], session: "session-1"))
        }
        XCTAssertFalse(connection.owns(sessionId: "session-1", threadId: "t1"))
        XCTAssertTrue(connection.owns(sessionId: "session-2", threadId: "t1"))
        XCTAssertEqual(host.starts.count, 2)
    }

    func testReopeningTheSameConversationDoesNotCutAScheduledRetry() async {
        await connected()
        host.startReply = .reject("Connection refused")
        _ = notify("close", ["reason": "error"])
        await clock.advance(seconds: 0)
        await turnOn("t1")
        XCTAssertEqual(host.starts.count, 2)
        await clock.advance(seconds: 0.5)
        XCTAssertEqual(host.starts.count, 3)
    }

    func testABackendRestartForgetsEverything() async {
        await turnOn("t1")
        host.holdStops = true
        connection.leave()
        connection.reset()
        await clock.advance(seconds: 60)
        XCTAssertNil(connection.voiceThread)
        await turnOn("t1")
        XCTAssertEqual(host.calls.last, .start("t1", "session-2"), "no stop from before the restart blocks it")
    }

    func testThePageGetsTheStateItShows() throws {
        func json(_ state: RealtimeConnectionState) throws -> NSDictionary {
            let data = try JSONEncoder().encode(HudConnectionUpdate(threadId: "t1", state: state))
            return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? NSDictionary)
        }
        XCTAssertEqual(try json(.connected), ["threadId": "t1", "state": ["kind": "connected", "threadId": "t1"]])
        XCTAssertEqual(
            try json(.reconnecting(.playback)),
            ["threadId": "t1", "state": ["kind": "reconnecting", "cause": "playback"]])
        XCTAssertEqual(
            try json(.failed(message: "No", retry: false)),
            ["threadId": "t1", "state": ["kind": "failed", "message": "No", "retry": false]])
        XCTAssertEqual(try json(.waitingForNetwork), ["threadId": "t1", "state": ["kind": "waitingForNetwork"]])
        XCTAssertEqual(try json(.connecting), ["threadId": "t1", "state": ["kind": "connecting"]])
        XCTAssertEqual(try json(.dormant), ["threadId": "t1", "state": ["kind": "dormant"]])
    }
}

import XCTest
@testable import HUD

@MainActor
final class PushToTalkTurnsTests: XCTestCase {
    private enum Call: Equatable {
        case stopPlayback
        case forwarding(Bool)
        case voiceTurn(VoiceTurnAction, String)
        case switchMode(VoiceInputMode)
        case ducking(VoiceDuckingState.Event)
        case bars(HudEvent)
        case wake
    }

    private final class FakeHost: PushToTalkHost {
        var activeInputMode: VoiceInputMode
        var liveThreadId: String?
        var voiceThreadId: String?
        var voiceRests = false
        var calls: [Call] = []
        var duckingState = VoiceDuckingState()

        init(mode: VoiceInputMode, liveThreadId: String?, voiceThreadId: String?) {
            activeInputMode = mode
            self.liveThreadId = liveThreadId
            self.voiceThreadId = voiceThreadId
        }

        func stopPlayback() { calls.append(.stopPlayback) }
        func setForwarding(_ forwarding: Bool) { calls.append(.forwarding(forwarding)) }
        func sendVoiceTurn(_ action: VoiceTurnAction, threadId: String) {
            calls.append(.voiceTurn(action, threadId))
        }
        func switchInputMode(to mode: VoiceInputMode) {
            activeInputMode = mode
            calls.append(.switchMode(mode))
        }
        func updateDucking(_ event: VoiceDuckingState.Event) {
            duckingState.apply(event)
            calls.append(.ducking(event))
        }
        func observe(_ event: HudEvent) { calls.append(.bars(event)) }
        func wakeVoice() { calls.append(.wake) }
    }

    private enum Voice {
        case live
        case reconnecting
        /// The provider ended the session for idleness; voice rests until asked for.
        case resting
        case off
    }

    private func make(_ mode: VoiceInputMode, voice: Voice = .live) -> (PushToTalkTurns, FakeHost) {
        let host = FakeHost(
            mode: mode,
            liveThreadId: voice == .live ? "thread-1" : nil,
            voiceThreadId: voice == .off ? nil : "thread-1")
        host.voiceRests = voice == .resting
        return (PushToTalkTurns(host: host), host)
    }

    private let press: [Call] = [
        .stopPlayback, .forwarding(true), .voiceTurn(.begin, "thread-1"),
        .ducking(.talkPressed), .bars(.talkPressed),
    ]

    func testPressAndReleaseBeginAndEndATurn() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        turns.handle(.pushToTalkUp)
        XCTAssertEqual(host.calls, press + [
            .forwarding(false), .voiceTurn(.end, "thread-1"),
            .ducking(.talkReleased), .bars(.talkReleased),
        ])
    }

    func testATypedRequestDuringAStreamingReplyKeepsMusicLowAfterTheOldReplyIsCancelled() {
        for mode in [VoiceInputMode.pushToTalk, .alwaysListening] {
            let (turns, host) = make(mode)
            host.updateDucking(.playback(active: true))
            host.updateDucking(.textRequestSent)
            host.updateDucking(.playback(active: false))
            turns.responseCancelled()
            XCTAssertTrue(host.duckingState.lowered)
            // A silent answer to the new request ends the exchange.
            turns.responseDone(toolCall: false)
            XCTAssertFalse(host.duckingState.lowered)
        }
    }

    func testATypedRequestDuringAStreamingReplyKeepsMusicLowWhenTheOldReplyFinishesBeforeCancellation() {
        for mode in [VoiceInputMode.pushToTalk, .alwaysListening] {
            let (turns, host) = make(mode)
            host.updateDucking(.playback(active: true))
            host.updateDucking(.textRequestSent)
            host.updateDucking(.playback(active: false))
            turns.responseDone(toolCall: false)
            XCTAssertTrue(host.duckingState.lowered)
            // A silent answer to the new request ends the exchange.
            turns.responseDone(toolCall: false)
            XCTAssertFalse(host.duckingState.lowered)
        }
    }

    func testFnWhileHoldingDiscardsTheTurnAndStopsJT() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        // The key state reports both, as Fn during a hold does.
        turns.handle(.pushToTalkAbort)
        turns.handle(.interrupt)
        XCTAssertEqual(host.calls, press + [
            .forwarding(false), .stopPlayback, .voiceTurn(.discard, "thread-1"),
            .ducking(.talkDiscarded), .bars(.talkDiscarded),
            .stopPlayback, .voiceTurn(.stop, "thread-1"),
            .ducking(.stopPressed), .bars(.replyEndedSilently),
        ])
    }

    func testAClickedAnswerStopsJTAndSendsNoStop() {
        for mode in [VoiceInputMode.pushToTalk, .alwaysListening] {
            let (turns, host) = make(mode)
            turns.clicked()
            XCTAssertEqual(host.calls, [.stopPlayback, .ducking(.stopPressed), .bars(.replyEndedSilently)])
        }
    }

    func testAClickWhileHoldingTheTalkKeysLeavesTheTurnOpen() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        turns.clicked()
        XCTAssertEqual(host.calls, press + [.stopPlayback])
        XCTAssertTrue(turns.turnOpen)
    }

    func testAlwaysListeningIgnoresTheTalkKeysButStopsJT() {
        let (turns, host) = make(.alwaysListening)
        turns.handle(.pushToTalkDown)
        turns.handle(.pushToTalkAbort)
        turns.handle(.pushToTalkUp)
        XCTAssertEqual(host.calls, [])
        turns.handle(.interrupt)
        XCTAssertEqual(host.calls, [
            .stopPlayback, .voiceTurn(.stop, "thread-1"), .ducking(.stopPressed), .bars(.replyEndedSilently),
        ])
    }

    func testWithoutAVoiceSessionThePressDoesNothingAndStopOnlySilencesJT() {
        let (turns, host) = make(.pushToTalk, voice: .off)
        turns.handle(.pushToTalkDown)
        turns.handle(.pushToTalkUp)
        turns.handle(.interrupt)
        XCTAssertEqual(host.calls, [.stopPlayback])
    }

    func testWhileReconnectingStopReachesTheBackendAndTalkKeysDoNothing() {
        let (turns, host) = make(.pushToTalk, voice: .reconnecting)
        turns.handle(.pushToTalkDown)
        turns.handle(.pushToTalkUp)
        turns.handle(.interrupt)
        XCTAssertEqual(host.calls, [.stopPlayback, .voiceTurn(.stop, "thread-1")])
    }

    func testATalkPressWakesADormantSessionAndOpensNoTurn() {
        for mode in [VoiceInputMode.pushToTalk, .alwaysListening] {
            let (turns, host) = make(mode, voice: .resting)
            XCTAssertTrue(turns.handle(.pushToTalkDown), "\(mode): the press reports the wake")
            XCTAssertFalse(turns.turnOpen, "\(mode)")
            turns.handle(.pushToTalkUp)
            turns.handle(.pushToTalkAbort)
            XCTAssertEqual(host.calls, [.wake], "\(mode): the press only wakes voice")
        }
    }

    func testAHoldTheSessionEndsUnderIsTakenBackInItsOwnConversation() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        // The connection is lost, then voice restarts on another conversation.
        host.liveThreadId = nil
        host.voiceThreadId = "thread-2"
        host.calls = []
        turns.reset()
        turns.reset()
        XCTAssertEqual(host.calls, [
            .voiceTurn(.discard, "thread-1"), .forwarding(false), .ducking(.sessionEnded),
            .forwarding(false), .ducking(.sessionEnded),
        ])
        XCTAssertFalse(turns.turnOpen)
    }

    func testAModeChosenWhileHoldingWaitsForTheRelease() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        host.calls = []
        turns.setInputMode(.alwaysListening)
        XCTAssertEqual(host.calls, [])

        turns.handle(.pushToTalkUp)
        XCTAssertEqual(host.calls, [
            .forwarding(false), .voiceTurn(.end, "thread-1"), .ducking(.talkReleased), .bars(.talkReleased),
            .ducking(.sessionEnded), .switchMode(.alwaysListening),
        ])
    }

    func testChoosingTheCurrentModeAgainWhileHoldingCancelsTheChange() {
        let (turns, host) = make(.pushToTalk)
        turns.handle(.pushToTalkDown)
        turns.setInputMode(.alwaysListening)
        turns.setInputMode(.pushToTalk)
        host.calls = []
        turns.handle(.pushToTalkUp)
        XCTAssertFalse(host.calls.contains(.switchMode(.alwaysListening)))
    }

    func testAModeChosenWithoutAHoldSwitchesAtOnce() {
        let (turns, host) = make(.alwaysListening)
        turns.setInputMode(.pushToTalk)
        XCTAssertEqual(host.calls, [.ducking(.sessionEnded), .switchMode(.pushToTalk)])
    }

    func testTurnResultsDriveTheBarsOnlyInPushToTalk() {
        let (turns, host) = make(.pushToTalk)
        turns.turnEnded(replyRequested: false)
        turns.responseDone(toolCall: true)
        turns.responseDone(toolCall: false)
        XCTAssertEqual(host.calls, [
            .ducking(.turnEnded(replyRequested: false)), .bars(.turnEndedWithoutReply),
            .ducking(.responseDone(toolCall: true)),
            .ducking(.responseDone(toolCall: false)), .bars(.replyEndedSilently),
        ])

        let (always, alwaysHost) = make(.alwaysListening)
        always.responseDone(toolCall: false)
        XCTAssertEqual(alwaysHost.calls, [.ducking(.responseDone(toolCall: false))])
    }

    func testTheStartRequestCarriesTheChosenMode() throws {
        let params = try XCTUnwrap(
            realtimeStartParams(threadId: "thread-1", sessionId: "session-1", inputMode: .pushToTalk)
                as? [String: String])
        XCTAssertEqual(params, [
            "threadId": "thread-1", "outputModality": "audio", "voiceSessionId": "session-1",
            "inputMode": "pushToTalk",
        ])
    }
}

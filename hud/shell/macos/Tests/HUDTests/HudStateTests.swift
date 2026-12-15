import XCTest
@testable import HUD

final class HudStateTests: XCTestCase {
    func testARestedSessionShowsIdle() {
        for before: [HudEvent] in [
            [.sessionStarted],
            [.sessionStarted, .playback(active: true)],
            [.sessionStarted, .talkPressed, .talkReleased],
        ] {
            var tracker = HudStateTracker()
            before.forEach { _ = tracker.apply($0) }
            _ = tracker.apply(.sessionRested)
            XCTAssertEqual(tracker.state, .idle, "\(before)")
            XCTAssertFalse(tracker.state.outlined, "a rested session is not drawn as failed")
        }
    }

    func testARestedSessionWakesThroughConnecting() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.sessionRested)
        XCTAssertEqual(tracker.apply(.connecting), .connecting)
        XCTAssertEqual(tracker.apply(.sessionStarted), .idle)
    }

    func testAMicrophoneThatCannotHearStillShowsFailedWhileResting() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.microphone(hears: false))
        XCTAssertNil(tracker.apply(.sessionRested))
        XCTAssertEqual(tracker.state, .failed)
    }

    /// The page knows the states by these names (`web/src/state/jt-state.ts`).
    func testEveryStateHasTheNameThePageKnows() throws {
        let page = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../web/src/state/jt-state.ts").standardizedFileURL
        let source = try String(contentsOf: page, encoding: .utf8)
        for state in HudState.allCases {
            XCTAssertTrue(source.contains("  \(state.rawValue): \""), state.rawValue)
            XCTAssertEqual(state.pageScript, "window.hudState?.receive(\"\(state.rawValue)\")")
        }
    }
}

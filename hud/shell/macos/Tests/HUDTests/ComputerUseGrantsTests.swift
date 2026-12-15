import XCTest
@testable import HUD

final class ComputerUseGrantsTests: XCTestCase {
    private func update(_ id: String, executor: String, status: String = "running") -> String {
        #"{"jsonrpc":"2.0","method":"delegation/updated","params":{"delegation":{"id":"\#(id)","executor":"\#(executor)","status":"\#(status)"}}}"#
    }

    /// A computer_use task's start asks once for the grants still missing, and nothing else asks.
    func testAComputerUseTaskAsksOnceForWhatIsMissing() {
        var requested: [ComputerUseGrant] = []
        var grants = ComputerUseGrants()
        grants.isGranted = { $0 == .accessibility }
        grants.request = { requested.append($0) }

        XCTAssertEqual(grants.observe(update("dlg_1", executor: "codex")), [])
        XCTAssertEqual(grants.observe(#"{"method":"thread/voice/event","params":{}}"#), [])
        XCTAssertEqual(grants.observe(update("dlg_2", executor: "computer_use")), [.screenRecording])
        XCTAssertEqual(grants.observe(update("dlg_2", executor: "computer_use", status: "idle")), [])
        XCTAssertEqual(requested, [.screenRecording])
    }

    func testNothingIsAskedWhenBothAreGiven() {
        var requested: [ComputerUseGrant] = []
        var grants = ComputerUseGrants()
        grants.isGranted = { _ in true }
        grants.request = { requested.append($0) }

        XCTAssertEqual(grants.observe(update("dlg_3", executor: "computer_use")), [])
        XCTAssertEqual(requested, [])
    }

    private func screenContextWrite(_ id: Int, _ on: Bool, key: String = "realtime.screen_context") -> String {
        #"{"id":\#(id),"method":"config/batchWrite","params":{"edits":[{"keyPath":"\#(key)","value":\#(on),"mergeStrategy":"replace"}],"reloadUserConfig":true}}"#
    }

    /// Turning screen context on asks for Screen Recording once the backend has written it, and
    /// only then; turning it off, another setting or a refused write asks nothing.
    func testTurningScreenContextOnAsksForScreenRecordingOnceWritten() {
        var requested: [ComputerUseGrant] = []
        var grants = ComputerUseGrants()
        grants.isGranted = { $0 == .accessibility }
        grants.request = { requested.append($0) }

        grants.observePageRequest(screenContextWrite(7, true))
        XCTAssertEqual(requested, [])
        XCTAssertEqual(grants.observe(#"{"id":6,"result":{}}"#), [])
        XCTAssertEqual(grants.observe(#"{"id":7,"result":{"status":"ok"}}"#), [.screenRecording])
        XCTAssertEqual(grants.observe(#"{"id":7,"result":{"status":"ok"}}"#), [])

        grants.observePageRequest(screenContextWrite(8, false))
        grants.observePageRequest(screenContextWrite(9, true, key: "realtime.voice"))
        grants.observePageRequest(screenContextWrite(10, true))
        XCTAssertEqual(grants.observe(#"{"id":8,"result":{}}"#), [])
        XCTAssertEqual(grants.observe(#"{"id":9,"result":{}}"#), [])
        XCTAssertEqual(grants.observe(#"{"id":10,"error":{"code":-32600,"message":"read-only"}}"#), [])
        XCTAssertEqual(requested, [.screenRecording])
    }

    func testTurningScreenContextOnAsksNothingWhenScreenRecordingIsGiven() {
        var requested: [ComputerUseGrant] = []
        var grants = ComputerUseGrants()
        grants.isGranted = { _ in true }
        grants.request = { requested.append($0) }

        grants.observePageRequest(screenContextWrite(3, true))
        XCTAssertEqual(grants.observe(#"{"id":3,"result":{}}"#), [])
        XCTAssertEqual(grants.voiceStarting(config: ["realtime": ["screen_context": true]]), [])
        XCTAssertEqual(requested, [])
    }

    /// A voice session starting with screen context on asks for Screen Recording when it is
    /// missing; with it off, unset or unread, nothing is asked.
    func testAVoiceSessionStartingWithScreenContextOnAsksForScreenRecording() {
        var requested: [ComputerUseGrant] = []
        var grants = ComputerUseGrants()
        grants.isGranted = { _ in false }
        grants.request = { requested.append($0) }

        XCTAssertEqual(grants.voiceStarting(config: nil), [])
        XCTAssertEqual(grants.voiceStarting(config: [:]), [])
        XCTAssertEqual(grants.voiceStarting(config: ["realtime": ["voice": "marin"]]), [])
        XCTAssertEqual(grants.voiceStarting(config: ["realtime": ["screen_context": false]]), [])
        XCTAssertEqual(grants.voiceStarting(config: ["realtime": ["screen_context": true]]), [.screenRecording])
        XCTAssertEqual(requested, [.screenRecording])
    }
}

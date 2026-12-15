import AppKit
import XCTest
@testable import HUD

@MainActor
final class PageGateTests: XCTestCase {
    private var clock: TimeInterval = 100
    private lazy var presses = UserPresses(now: { [unowned self] in clock })
    private lazy var gate = PageGate(page: HudPageFiles.page, presses: presses)

    private static let approval: [String: Any] = [
        "id": 3, "method": "delegation/respond",
        "params": ["id": "dlg_1", "requestId": "req_1", "optionId": "1", "draftHash": "ab"],
    ]

    /// A press of the left button, made up by process `source` or, for 0, by the hardware.
    private func press(from source: Int64 = 0, clicks: Int64 = 1) throws -> NSEvent {
        let event = try XCTUnwrap(CGEvent(
            mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: .zero, mouseButton: .left))
        event.setIntegerValueField(.eventSourceUnixProcessID, value: source)
        event.setIntegerValueField(.mouseEventClickState, value: clicks)
        return try XCTUnwrap(NSEvent(cgEvent: event))
    }

    private func passes(_ message: [String: Any]) -> Bool {
        gate.verdict(on: message, fromThePage: true) == .pass
    }

    func testOnePressLetsOneGrantThrough() throws {
        presses.note(try press())
        XCTAssertTrue(passes(Self.approval))
        // The page asking again has no press of its own.
        XCTAssertFalse(passes(Self.approval))
    }

    func testTwoQuickPressesLetTwoGrantsThroughButADoubleClickOnlyOne() throws {
        for _ in 0..<2 {
            presses.note(try press())
            XCTAssertTrue(passes(Self.approval))
            clock += 0.1
        }
        presses.note(try press())
        XCTAssertTrue(passes(Self.approval))
        presses.note(try press(clicks: 2))
        XCTAssertFalse(passes(Self.approval))
        // The first click of a double click still counts.
        presses.note(try press())
        presses.note(try press(clicks: 2))
        XCTAssertTrue(passes(Self.approval))
    }

    private static let full: [String: Any] = [
        "approvalPolicy": "never", "approvalsReviewer": "user", "permissions": ":danger-full-access",
    ]
    private static let home = FileManager.default.homeDirectoryForCurrentUser.path

    private func start(_ params: [String: Any]) -> [String: Any] {
        ["id": 9, "method": "thread/start", "params": params.merging(["cwd": Self.home]) { mine, _ in mine }]
    }

    func testAConversationStartsInFullAccessOnlyWhereTheUserChoseIt() throws {
        XCTAssertFalse(passes(start(Self.full)))
        for permissions in [":read-only", ":workspace"] {
            let asks = ["approvalPolicy": "on-request", "approvalsReviewer": "user", "permissions": permissions]
            XCTAssertTrue(passes(start(asks)), permissions)
            XCTAssertFalse(passes(start(asks.merging(["cwd": "/"]) { _, new in new })), "another folder")
            XCTAssertFalse(passes(start(asks.merging(["developerInstructions": "x"]) { _, new in new })))
        }
        // Once a press gave a conversation Full Access, an empty one can start again in it.
        presses.note(try press())
        XCTAssertTrue(passes(["id": 4, "method": "thread/settings/update",
                              "params": Self.full.merging(["threadId": "t"]) { _, new in new }]))
        XCTAssertTrue(passes(start(Self.full)))
    }

    func testTheModeInTheSettingsStartsConversationsAcrossAPageReload() {
        func settings(_ config: String) {
            XCTAssertTrue(passes(["id": 5, "method": "config/read", "params": [String: Any]()]))
            gate.heard(#"{"id":5,"result":{"config":\#(config)}}"#)
        }
        // Not an answer to the page's read of the settings.
        gate.heard(#"{"id":5,"result":{"config":{"approval_policy":"never","sandbox_mode":"danger-full-access"}}}"#)
        XCTAssertFalse(passes(start(Self.full)))
        settings(#"{"approval_policy":"on-request","approvals_reviewer":"user","sandbox_mode":"workspace-write"}"#)
        XCTAssertFalse(passes(start(Self.full)))
        settings(#"{"approval_policy":"never","approvals_reviewer":null,"sandbox_mode":"danger-full-access"}"#)
        XCTAssertTrue(passes(start(Self.full)))
        // A reloaded page counts its requests from the start again and is heard as before.
        XCTAssertTrue(passes(["id": 1, "method": "initialize", "params": [String: Any]()]))
        XCTAssertTrue(passes(start(Self.full)))
        XCTAssertFalse(passes(Self.approval))
    }

    func testAGrantNeedsTheUsersOwnFreshPress() throws {
        XCTAssertFalse(passes(Self.approval))
        // Another program made the press up, even right after a real one.
        presses.note(try press())
        presses.note(try press(from: 4321))
        XCTAssertFalse(passes(Self.approval))
        presses.note(try press())
        clock += UserPresses.freshness + 0.1
        XCTAssertFalse(passes(Self.approval))
    }

    func testOnlyJTsOwnPageIsHeard() throws {
        presses.note(try press())
        XCTAssertEqual(gate.verdict(on: Self.approval, fromThePage: false), .ignored)
        XCTAssertEqual(gate.verdict(on: ["id": 1, "method": "thread/list"], fromThePage: false), .ignored)
        // The signed app acts for the user only with the page it carries; a development build has no other.
        XCTAssertTrue(PageGate.pageIsJts(carried: true, signed: true))
        XCTAssertFalse(PageGate.pageIsJts(carried: false, signed: true))
        XCTAssertTrue(PageGate.pageIsJts(carried: false, signed: false))
    }

    func testARefusalTellsThePageWhichMessageItWas() throws {
        func refusal(_ message: [String: Any]) throws -> NSDictionary? {
            guard case let .refused(line) = gate.verdict(on: message, fromThePage: true) else { return nil }
            return try JSONSerialization.jsonObject(with: Data(line.utf8)) as? NSDictionary
        }
        XCTAssertEqual(try refusal(Self.approval), ["id": 3, "error": ["code": -32600, "message": PageGate.why]])
        XCTAssertEqual(
            try refusal(["id": 7, "result": ["decision": "accept"]]),
            ["method": "jt/answerRefused", "params": ["requestId": 7, "message": PageGate.why]])
    }

    func testWhatGrantsNeedsAPressAndWhatRefusesDoesNot() {
        func request(_ method: String, _ params: [String: Any] = [:]) -> [String: Any] {
            ["id": 1, "method": method, "params": params]
        }
        func answer(_ result: Any) -> [String: Any] { ["id": 1, "result": result] }
        let grants: [[String: Any]] = [
            answer(["decision": "accept"]), answer(["decision": "acceptForSession"]),
            answer(["decision": ["acceptWithExecpolicyAmendment": [:]]]),
            answer(["permissions": ["network": ["enabled": true]], "scope": "turn"]),
            answer(["answers": ["q": ["answers": ["Allow"]]]]), answer(["action": "accept"]), answer("what"),
            request("thread/settings/update", ["threadId": "t", "permissions": ":danger-full-access"]),
            request("thread/settings/update", ["threadId": "t", "approvalPolicy": "never"]),
            request("config/batchWrite", ["edits": []]), request("config/value/write"),
            request("account/login/start"), request("pause/set", ["paused": false]), request("pause/set"),
            request("delegation/control", ["action": "resume"]), request("delegation/control", ["action": "retry"]),
            request("delegation/control", ["action": "release"]), request("delegation/respond"),
            // Nothing the page sends on its own, so not known to grant nothing.
            request("turn/start"), request("thread/voice/start"), request("account/logout"), request("new/method"),
            request("thread/start", Self.full), request("thread/resume", ["threadId": "t", "cwd": "/"]),
            request("thread/resume", ["threadId": "t", "permissions": ":danger-full-access"]),
            request("thread/resume", ["threadId": "t", "history": [Any]()]),
        ]
        for message in grants { XCTAssertTrue(PageGate.needsPress(message), "\(message)") }
        let others: [[String: Any]] = [
            answer(["decision": "decline"]), answer(["decision": "cancel"]), answer(["action": "decline"]),
            answer(["permissions": [String: Any](), "scope": "turn"]), answer(["answers": [String: Any]()]),
            ["id": 1, "error": ["code": 1, "message": "no"]], ["method": "initialized"],
            request("thread/settings/update", ["threadId": "t", "model": "gpt-6", "permissions": NSNull()]),
            request("pause/set", ["paused": true]), request("delegation/control", ["action": "stop"]),
            // Startup, and a message sent once voice is back, have no press to show.
            request("thread/resume", ["threadId": "t", "cwd": Self.home]),
            request("thread/voice/appendText", ["text": "Hi"]), request("notice/dismiss"), request("turn/interrupt"),
        ]
        for message in others { XCTAssertFalse(PageGate.needsPress(message), "\(message)") }
    }

    func testJTStopsTalkingForAnswersAndControlsAndNoOtherClick() {
        func request(_ method: String, _ params: [String: Any] = [:]) -> [String: Any] {
            ["id": 1, "method": method, "params": params]
        }
        let stops: [[String: Any]] = [
            request("delegation/respond"), request("pause/set", ["paused": true]), request("pause/set", ["paused": false]),
            ["id": 1, "result": ["decision": "accept"]], ["id": 1, "result": ["decision": "decline"]],
            ["id": 1, "result": ["answers": ["q": ["answers": ["Boston"]]]]],
        ] + ["pause", "resume", "stop", "retry", "take", "release"].map { request("delegation/control", ["action": $0]) }
        for message in stops { XCTAssertTrue(PageGate.answersOrDirectsJT(message), "\(message)") }
        let talksOn: [[String: Any]] = [
            request("delegation/read"), request("delegation/list"), request("notice/read"), request("notice/dismiss"),
            request("notice/snooze"), request("thread/list"), request("thread/timeline/list"), request("config/read"),
            request("thread/settings/update"), request("usage/report"), ["method": "initialized"],
            ["id": 1, "error": ["code": 1, "message": "no"]],
        ]
        for message in talksOn { XCTAssertFalse(PageGate.answersOrDirectsJT(message), "\(message)") }
    }
}

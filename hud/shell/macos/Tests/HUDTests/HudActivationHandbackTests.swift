import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudActivationHandbackTests: XCTestCase {
    private let center = NotificationCenter()
    private var activated: [pid_t] = []
    private var rekeys = 0

    private func handback(activates: Bool = true) -> HudActivationHandback {
        HudActivationHandback(
            center: center,
            activate: { [unowned self] app in
                activated.append(app.processIdentifier)
                return activates
            },
            rekey: { [unowned self] in rekeys += 1 })
    }

    /// JT has given up activation to the other app.
    private func resigned() {
        center.post(name: NSApplication.didResignActiveNotification, object: nil)
    }

    /// An app that is running; the injected activation never actually activates it.
    private func runningApp() throws -> NSRunningApplication {
        try XCTUnwrap(NSWorkspace.shared.runningApplications.first { $0.bundleIdentifier == "com.apple.finder" })
    }

    private func settle() {
        let settled = expectation(description: "main queue")
        DispatchQueue.main.async { settled.fulfill() }
        wait(for: [settled], timeout: 1)
    }

    func testLeavingIsIgnoredUntilJTHasResignedAndTheHudHasTheKeyboard() throws {
        let previous = try runningApp()
        let handback = handback()

        handback.start(previous: previous)
        XCTAssertEqual(activated, [previous.processIdentifier])
        XCTAssertTrue(handback.inProgress)
        XCTAssertEqual(rekeys, 0, "a key window taken while JT is still active is lost again")

        resigned()
        XCTAssertEqual(rekeys, 1)
        XCTAssertTrue(handback.inProgress, "checks the hand-back queued still see it")
        settle()
        XCTAssertFalse(handback.inProgress)
    }

    func testWithoutAPreviousAppJTStaysActive() {
        let handback = handback()
        handback.start(previous: nil)
        XCTAssertEqual(activated, [])
        XCTAssertFalse(handback.inProgress)
    }

    func testAFailedActivationKeepsTheHudAsItIs() throws {
        let handback = handback(activates: false)
        handback.start(previous: try runningApp())
        XCTAssertEqual(rekeys, 0)
        settle()
        XCTAssertFalse(handback.inProgress)
    }

    func testCollapsingEndsTheHandback() throws {
        let previous = try runningApp()
        let handback = handback()
        handback.start(previous: previous)
        handback.cancel()
        resigned()
        XCTAssertEqual(rekeys, 0)
        XCTAssertFalse(handback.inProgress)
    }
}

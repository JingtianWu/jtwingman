import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudPointerMovesTests: XCTestCase {
    /// Global coordinates count down from the top of a 1000-point display with the menu bar.
    private static let primaryHeight: CGFloat = 1000

    private var panel: NSPanel!
    private var sent: [NSEvent] = []
    private var frontmost: Int?

    override func setUp() async throws {
        panel = OffScreenPanel(
            contentRect: NSRect(x: 100, y: 200, width: 400, height: 300),
            styleMask: [.nonactivatingPanel, .borderless], backing: .buffered, defer: false)
        panel.ignoresMouseEvents = false
        panel.orderFrontRegardless()
        sent = []
        frontmost = nil
    }

    override func tearDown() async throws {
        panel.orderOut(nil)
        panel = nil
    }

    private func makeMoves() -> HudPointerMoves {
        var moves = HudPointerMoves(window: panel)
        moves.frontmostWindow = { [unowned self] _ in frontmost ?? panel.windowNumber }
        moves.primaryHeight = { Self.primaryHeight }
        moves.send = { [unowned self] in sent.append($0) }
        return moves
    }

    /// A move as another app receives it: at a global point, with Shift held.
    private func otherAppsMove(_ type: CGEventType = .mouseMoved, at global: CGPoint) -> NSEvent {
        let cgEvent = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: global, mouseButton: .left)!
        cgEvent.flags = .maskShift
        return NSEvent(cgEvent: cgEvent)!
    }

    func testRelaysAMoveWhereTheWindowTakesTheMouseAtItsPointInTheWindow() {
        // 150, 600 from the top left is 150, 400 on AppKit's screen: 50, 200 in the window.
        let event = otherAppsMove(at: CGPoint(x: 150, y: 600))
        makeMoves().relay(event)
        XCTAssertEqual(sent.count, 1)
        let move = sent[0]
        XCTAssertEqual(move.type, .mouseMoved)
        XCTAssertEqual(move.windowNumber, panel.windowNumber)
        XCTAssertEqual(move.locationInWindow, NSPoint(x: 50, y: 200))
        XCTAssertEqual(move.timestamp, event.timestamp)
        XCTAssertTrue(move.modifierFlags.contains(.shift))
    }

    func testRelaysNothingWhereTheWindowIgnoresTheMouse() {
        panel.ignoresMouseEvents = true
        makeMoves().relay(otherAppsMove(at: CGPoint(x: 150, y: 600)))
        XCTAssertTrue(sent.isEmpty)
    }

    func testRelaysNothingWhereAnotherWindowIsInFront() {
        frontmost = panel.windowNumber + 1
        makeMoves().relay(otherAppsMove(at: CGPoint(x: 150, y: 600)))
        XCTAssertTrue(sent.isEmpty)
    }

    func testRelaysNothingOutsideTheWindow() {
        // 150, 400 from the top left is 150, 600 on AppKit's screen, above the window.
        makeMoves().relay(otherAppsMove(at: CGPoint(x: 150, y: 400)))
        XCTAssertTrue(sent.isEmpty)
    }

    func testRelaysNoDrag() {
        makeMoves().relay(otherAppsMove(.leftMouseDragged, at: CGPoint(x: 150, y: 600)))
        XCTAssertTrue(sent.isEmpty)
    }

    func testRelaysNothingWhileTheWindowIsHidden() {
        panel.orderOut(nil)
        makeMoves().relay(otherAppsMove(at: CGPoint(x: 150, y: 600)))
        XCTAssertTrue(sent.isEmpty)
    }
}

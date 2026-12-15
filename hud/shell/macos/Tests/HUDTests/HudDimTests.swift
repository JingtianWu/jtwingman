import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudDimTests: XCTestCase {
    func testDimsTheWholeDisplayAroundTheHUDAndLetsClicksThrough() throws {
        let screen = try XCTUnwrap(NSScreen.screens.first)
        let dim = HudDim(panelType: OffScreenPanel.self)
        let color = NSColor(srgbRed: 0, green: 0, blue: 0, alpha: 0.45)
        dim.show(on: screen, around: screen.visibleFrame, color: color, fade: 0, elapsed: 0)
        defer { dim.panel.orderOut(nil) }

        XCTAssertTrue(dim.panel.isVisible)
        XCTAssertEqual(dim.panel.frame, screen.frame)
        XCTAssertTrue(dim.panel.ignoresMouseEvents)
        XCTAssertGreaterThan(dim.panel.level.rawValue, NSWindow.Level.mainMenu.rawValue)
        XCTAssertGreaterThan(dim.panel.level.rawValue, Int(CGWindowLevelForKey(.dockWindow)))
        let view = try XCTUnwrap(dim.panel.contentView as? HudDimView)
        XCTAssertEqual(view.color, color)
        let visible = screen.visibleFrame
        XCTAssertEqual(
            view.hole,
            NSRect(
                x: visible.minX - screen.frame.minX, y: visible.minY - screen.frame.minY,
                width: visible.width, height: visible.height))
    }

    func testAFadeOutDoesNotHideALaterShow() throws {
        let screen = try XCTUnwrap(NSScreen.screens.first)
        let dim = HudDim(panelType: OffScreenPanel.self)
        let color = NSColor(srgbRed: 0, green: 0, blue: 0, alpha: 0.45)
        dim.show(on: screen, around: screen.visibleFrame, color: color, fade: 0, elapsed: 0)
        defer { dim.panel.orderOut(nil) }
        dim.hide(fade: 0.05, elapsed: 0)
        dim.show(on: screen, around: screen.visibleFrame, color: color, fade: 0, elapsed: 0)
        let settled = expectation(description: "fades settled")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { settled.fulfill() }
        wait(for: [settled], timeout: 1)
        XCTAssertTrue(dim.panel.isVisible)

        dim.hide()
        let hidden = expectation(description: "hidden")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { hidden.fulfill() }
        wait(for: [hidden], timeout: 1)
        XCTAssertFalse(dim.panel.isVisible)
    }

    func testJoinsThePagesFadeAtThePointItHasReached() throws {
        let screen = try XCTUnwrap(NSScreen.screens.first)
        let dim = HudDim(panelType: OffScreenPanel.self)
        let color = NSColor(srgbRed: 0, green: 0, blue: 0, alpha: 0.45)
        dim.show(on: screen, around: screen.visibleFrame, color: color, fade: 0.15, elapsed: 0.05)
        defer { dim.panel.orderOut(nil) }
        let layer = try XCTUnwrap(dim.panel.contentView?.layer)
        let fade = try XCTUnwrap(layer.animation(forKey: "fade") as? CABasicAnimation)
        XCTAssertEqual(fade.fromValue as? CGFloat, 0)
        XCTAssertEqual(fade.toValue as? CGFloat, 1)
        XCTAssertEqual(fade.duration, 0.15)
        XCTAssertEqual(fade.beginTime, layer.convertTime(CACurrentMediaTime(), from: nil) - 0.05, accuracy: 0.01)

        dim.hide(fade: 0.15, elapsed: 0.2)
        XCTAssertNil(layer.animation(forKey: "fade"))
        XCTAssertEqual(dim.panel.contentView?.alphaValue, 0)
    }
}

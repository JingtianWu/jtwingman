import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudOutsideDismissalTests: XCTestCase {
    private let center = NotificationCenter()
    private let workspaceCenter = NotificationCenter()
    private var dismissal: HudOutsideDismissal?
    private var appHoldsFocus = false
    private var collapsesOnLeave = true
    private var overPanel = false
    private var pickerFrames: [NSRect] = []
    private var collapses = 0
    private var clickHandler: ((NSEvent) -> Void)?
    private var keyHandler: ((NSEvent) -> NSEvent?)?
    private var clickMonitorsInstalled = 0
    private var clickMonitorsCleared = 0

    private func observe() {
        dismissal = HudOutsideDismissal(
            center: center,
            workspaceCenter: workspaceCenter,
            globalMonitorInstaller: { [unowned self] _, handler in
                clickMonitorsInstalled += 1
                clickHandler = handler
                return NSObject()
            },
            localMonitorInstaller: { [unowned self] _, handler in
                keyHandler = handler
                return NSObject()
            },
            monitorClearer: { [unowned self] monitor in
                if monitor != nil { clickMonitorsCleared += 1 }
                monitor = nil
                clickHandler = nil
            },
            appHoldsFocus: { [unowned self] in appHoldsFocus },
            pickerFrames: { [unowned self] in pickerFrames },
            collapsesOnLeave: { [unowned self] in collapsesOnLeave },
            ownsPoint: { [unowned self] _ in overPanel },
            collapse: { [unowned self] in collapses += 1 })
        dismissal?.opened()
    }

    private func resignKey() {
        center.post(name: NSWindow.didResignKeyNotification, object: nil)
    }

    private func click() {
        let event = NSEvent.mouseEvent(
            with: .leftMouseDown, location: NSEvent.mouseLocation, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        clickHandler?(event)
    }

    /// The Emoji & Symbols item of the Edit menu, as Control+Command+Space sends it.
    private func pickerShortcut() {
        let item = NSMenuItem(
            title: "Emoji & Symbols", action: #selector(NSApplication.orderFrontCharacterPalette(_:)),
            keyEquivalent: " ")
        center.post(name: NSMenu.didSendActionNotification, object: NSMenu(), userInfo: ["MenuItem": item])
    }

    /// A modifier key changing: Fn is key code 63, Control 59.
    private func modifierChanged(_ keyCode: UInt16, _ flags: NSEvent.ModifierFlags) {
        let event = NSEvent.keyEvent(
            with: .flagsChanged, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0,
            context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: keyCode)!
        _ = keyHandler?(event)
    }

    private func anotherAppActivated() {
        workspaceCenter.post(name: NSWorkspace.didActivateApplicationNotification, object: nil)
    }

    /// Lets the check queued by a resign run.
    private func settle() {
        let settled = expectation(description: "main queue")
        DispatchQueue.main.async { settled.fulfill() }
        wait(for: [settled], timeout: 1)
    }

    /// Lets a picker request's hold end.
    private func waitOutPickerHold() {
        let ended = expectation(description: "picker hold")
        DispatchQueue.main.asyncAfter(deadline: .now() + HudOutsideDismissal.pickerRequestHold + 0.1) {
            ended.fulfill()
        }
        wait(for: [ended], timeout: HudOutsideDismissal.pickerRequestHold + 2)
    }

    private var aroundPointer: NSRect {
        let pointer = NSEvent.mouseLocation
        return NSRect(x: pointer.x - 5, y: pointer.y - 5, width: 10, height: 10)
    }

    // Focus

    func testFocusLeavingJTCollapsesIt() {
        observe()
        resignKey()
        settle()
        XCTAssertEqual(collapses, 1)
    }

    func testFocusMovingToAnotherJTWindowKeepsItOpen() {
        observe()
        appHoldsFocus = true
        resignKey()
        settle()
        XCTAssertEqual(collapses, 0)
    }

    /// AppKit hands key status to the destination after the resign; the check waits for it.
    func testFocusIsCheckedAfterTheHandOver() {
        observe()
        resignKey()
        appHoldsFocus = true
        settle()
        XCTAssertEqual(collapses, 0)
    }

    func testFocusModeKeepsItOpenUntilItEnds() {
        observe()
        collapsesOnLeave = false
        resignKey()
        settle()
        XCTAssertEqual(collapses, 0)

        collapsesOnLeave = true
        resignKey()
        settle()
        XCTAssertEqual(collapses, 1)
    }

    func testACheckQueuedBeforeAReopenLeavesTheNewPresentationOpen() {
        observe()
        resignKey()
        dismissal?.collapsed()
        dismissal?.opened()
        settle()
        XCTAssertEqual(collapses, 0)
    }

    // Clicks

    /// The desktop with Finder already in front: JT keeps focus, yet the click leaves it.
    func testAClickOutsideJTCollapsesItEvenWhileJTKeepsFocus() {
        observe()
        appHoldsFocus = true
        click()
        XCTAssertEqual(collapses, 1)
    }

    /// A system popup for JT's text is drawn over JT's panel.
    func testAClickOverJTsPanelsKeepsItOpen() {
        observe()
        overPanel = true
        click()
        XCTAssertEqual(collapses, 0)
    }

    func testFocusModeKeepsItOpenOnClicks() {
        observe()
        collapsesOnLeave = false
        click()
        XCTAssertEqual(collapses, 0)
    }

    func testClicksAreWatchedOnlyWhileTheHUDIsOpen() {
        observe()
        XCTAssertEqual(clickMonitorsInstalled, 1)
        dismissal?.collapsed()
        XCTAssertEqual(clickMonitorsCleared, 1)
        click()
        XCTAssertEqual(collapses, 0)
        dismissal?.opened()
        XCTAssertEqual(clickMonitorsInstalled, 2)
    }

    // The emoji picker

    func testThePickerShortcutKeepsItOpenWhileThePickerOpensAndIsShown() {
        observe()
        pickerShortcut()
        resignKey()
        settle()
        XCTAssertEqual(collapses, 0)

        pickerFrames = [NSRect(x: 0, y: 0, width: 346, height: 470)]
        waitOutPickerHold()
        XCTAssertEqual(collapses, 0)
    }

    func testAFnTapKeepsItOpenWhileThePickerOpens() {
        observe()
        modifierChanged(63, .function)
        modifierChanged(63, [])
        resignKey()
        settle()
        XCTAssertEqual(collapses, 0)
    }

    func testControlFnIsNotAPickerRequest() {
        observe()
        modifierChanged(63, .function)
        modifierChanged(59, [.function, .control])
        modifierChanged(63, .control)
        modifierChanged(59, [])
        resignKey()
        settle()
        XCTAssertEqual(collapses, 1)
    }

    /// Fn set to another action: no picker shows, so JT collapses once the hold ends.
    func testARequestWhosePickerNeverShowsCollapsesItOnceTheHoldEnds() {
        observe()
        pickerShortcut()
        resignKey()
        settle()
        XCTAssertEqual(collapses, 0)

        waitOutPickerHold()
        XCTAssertEqual(collapses, 1)
    }

    func testWithThePickerShownAClickOnItKeepsItOpenAndAClickElsewhereCollapsesIt() {
        observe()
        pickerFrames = [aroundPointer]
        click()
        XCTAssertEqual(collapses, 0)

        pickerFrames = [aroundPointer.offsetBy(dx: 1000, dy: 1000)]
        click()
        XCTAssertEqual(collapses, 1)
    }

    func testAnotherAppActivatingCollapsesItEvenWithThePickerShown() {
        observe()
        pickerFrames = [aroundPointer]
        anotherAppActivated()
        settle()
        XCTAssertEqual(collapses, 1)
    }
}

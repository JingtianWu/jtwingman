import XCTest
import WebKit
@testable import HUD

final class HudPresentationTests: XCTestCase {
    @MainActor
    func testWindowTakesTheMouseOnlyWhereItDoesNotIgnoreIt() {
        let hud = HudPanel(page: URL(string: "about:blank")!, pageFiles: nil, attachments: .forTests(), messageHandler: ScriptHandler())
        hud.panel.setFrame(NSRect(x: 100, y: 50, width: 800, height: 600), display: false)
        let inside = NSPoint(x: 500, y: 300)
        hud.panel.ignoresMouseEvents = false
        XCTAssertTrue(hud.takesMouse(at: inside))
        XCTAssertFalse(hud.takesMouse(at: NSPoint(x: 50, y: 300)))
        hud.panel.ignoresMouseEvents = true
        XCTAssertFalse(hud.takesMouse(at: inside))
        XCTAssertEqual(hud.pagePoint(inside), NSPoint(x: 400, y: 350))
    }

    /// Nothing is drawn behind the page, so the desktop shows between its panels and at their cut
    /// corners.
    @MainActor
    func testOnlyThePageIsDrawnAndItStaysDarkInLightMode() throws {
        let app = NSApplication.shared
        let previous = app.appearance
        app.appearance = NSAppearance(named: .aqua)
        defer { app.appearance = previous }
        let hud = HudPanel(page: URL(string: "about:blank")!, pageFiles: nil, attachments: .forTests(), messageHandler: ScriptHandler())
        XCTAssertEqual(try XCTUnwrap(hud.panel.contentView).subviews, [hud.webView])
        XCTAssertFalse(hud.panel.isOpaque)
        XCTAssertEqual(hud.panel.backgroundColor, .clear)
        XCTAssertEqual(hud.webView.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]), .darkAqua)
    }

    @MainActor
    func testErrorPageStaysDarkInLightMode() async throws {
        let app = NSApplication.shared
        let previous = app.appearance
        app.appearance = NSAppearance(named: .aqua)
        defer { app.appearance = previous }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("hud-dark-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let hud = HudPanel(
            page: HudPageFiles.page, pageFiles: HudPageFiles(root: root),
            attachments: .forTests(), messageHandler: ScriptHandler())
        let loaded = expectation(description: "Missing page loads its error response")
        let navigation = PageLoadHandler(loaded: loaded)
        hud.webView.navigationDelegate = navigation
        await fulfillment(of: [loaded], timeout: 10)

        let message = try await hud.webView.evaluateJavaScript("document.body.textContent.trim()") as? String
        XCTAssertEqual(message, "Not Found")
        let readableDarkPage = try await hud.webView.evaluateJavaScript("""
        (() => {
            const style = getComputedStyle(document.body);
            const channels = color => color.match(/[\\d.]+/g).slice(0, 3).map(Number);
            const background = channels(style.backgroundColor);
            const text = channels(style.color);
            return style.colorScheme === 'dark'
                && background.every(value => value <= 64 && value === background[0])
                && text.every(value => value >= 180 && value === text[0]);
        })()
        """) as? Bool
        XCTAssertEqual(readableDarkPage, true, "The error page must have a dark neutral background and light neutral text")
    }

    @MainActor
    func testPanelConfigurationHonorsLevelAfterFloatingBehavior() {
        let requested = NSWindow.Level.statusBar
        let panel = OverlayPanelFactory.makePanel(contentRect: .zero, level: requested, hasShadow: false)
        XCTAssertEqual(panel.level, requested)
        let configuration = HudPanel(page: URL(string: "about:blank")!, pageFiles: nil, attachments: .forTests(), messageHandler: ScriptHandler())
        XCTAssertEqual(configuration.panel.level, .floating)
        // The emoji picker (the Character Palette) draws at level 20; it must show above JT.
        let pickerLevel = 20
        XCTAssertLessThan(configuration.panel.level.rawValue, pickerLevel)
        guard let screen = NSScreen.screens.first else { return }
        let bar = EdgeBar(screen: screen, side: .left, onClick: {})
        XCTAssertGreaterThan(bar.panel.level.rawValue, configuration.panel.level.rawValue)
        bar.close()
    }
}

private final class PageLoadHandler: NSObject, WKNavigationDelegate {
    let loaded: XCTestExpectation

    init(loaded: XCTestExpectation) { self.loaded = loaded }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loaded.fulfill()
    }
}

private final class ScriptHandler: NSObject, WKScriptMessageHandler {
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {}
}

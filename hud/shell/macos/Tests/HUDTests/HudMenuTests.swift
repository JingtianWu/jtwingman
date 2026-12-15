import WebKit
import XCTest
@testable import HUD

final class HudMenuTests: XCTestCase {
    @MainActor
    func testHudFiltersBrowserCommandsWithoutReplacingEditingAndServiceActions() {
        let hud = HudPanel(page: URL(string: "about:blank")!, pageFiles: nil, attachments: .forTests(), messageHandler: MenuScriptHandler())
        defer { hud.webView.stopLoading() }
        let menu = NSMenu()
        let copy = NSMenuItem(title: "Localized Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "")
        copy.target = hud.webView
        let paste = NSMenuItem(title: "Localized Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "")
        paste.target = hud.webView
        let services = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        let submenu = NSMenu(title: "Services")
        services.submenu = submenu
        menu.addItem(.separator())
        for id in ["Reload", "OpenLinkInNewWindow", "OpenImageInNewWindow", "OpenMediaInNewWindow", "OpenFrameInNewWindow", "DownloadLinkedFile", "DownloadImage", "DownloadMedia", "ToggleFullScreen", "ToggleVideoViewer"] {
            let item = NSMenuItem(title: "Localized command", action: nil, keyEquivalent: "")
            item.identifier = NSUserInterfaceItemIdentifier("WKMenuItemIdentifier" + id)
            menu.addItem(item)
            menu.addItem(.separator())
        }
        menu.addItem(copy)
        menu.addItem(.separator())
        menu.addItem(.separator())
        menu.addItem(paste)
        menu.addItem(services)
        menu.addItem(.separator())
        hud.webView.willOpenMenu(menu, with: NSEvent())
        XCTAssertEqual(menu.items.count, 4)
        XCTAssertTrue(menu.items[0] === copy)
        XCTAssertTrue(menu.items[1].isSeparatorItem)
        XCTAssertTrue(menu.items[2] === paste)
        XCTAssertTrue(menu.items[3] === services)
        XCTAssertTrue(copy.target === hud.webView)
        XCTAssertTrue(services.submenu === submenu)
    }

    @MainActor
    func testReloadOnlyMenuHasNoRemainingCommands() {
        let hud = HudPanel(page: URL(string: "about:blank")!, pageFiles: nil, attachments: .forTests(), messageHandler: MenuScriptHandler())
        defer { hud.webView.stopLoading() }
        let menu = NSMenu()
        let reload = NSMenuItem(title: "Reload", action: nil, keyEquivalent: "")
        reload.identifier = NSUserInterfaceItemIdentifier("WKMenuItemIdentifierReload")
        menu.addItem(reload)
        menu.addItem(.separator())
        hud.webView.willOpenMenu(menu, with: NSEvent())
        XCTAssertTrue(menu.items.isEmpty)
    }

    @MainActor
    func testLinkBridgeAcceptsOnlyItsConfiguredPageOriginAndPath() {
        let page = URL(string: "http://127.0.0.1:5174/hud/")!
        XCTAssertTrue(HudExternalLinks.isTrustedSource(URL(string: "http://127.0.0.1:5174/hud/index.html"), page: page))
        for source in ["http://127.0.0.1:5173/hud/", "https://127.0.0.1:5174/hud/", "http://example.com:5174/hud/", "http://127.0.0.1:5174/other", "http://user@127.0.0.1:5174/hud/"] {
            XCTAssertFalse(HudExternalLinks.isTrustedSource(URL(string: source), page: page), source)
        }
        XCTAssertFalse(HudExternalLinks.isTrustedSource(nil, page: page))
    }

    @MainActor
    func testLinkRequestValidationPreservesSupportedSchemesAndRejectsOtherCommands() {
        for address in ["https://example.com/report", "http://example.com", "mailto:test@example.com", "tel:+1234"] {
            XCTAssertEqual(HudExternalLinks.linkRequest(["type": "open-link", "target": "external", "url": address])?.absoluteString, address)
        }
        for address in ["javascript:alert(1)", "file:///tmp/example", "data:text/html,test", "/relative", "https:"] {
            XCTAssertNil(HudExternalLinks.linkRequest(["type": "open-link", "target": "external", "url": address]), address)
        }
        XCTAssertNil(HudExternalLinks.linkRequest(["type": "other", "target": "external", "url": "https://example.com"]))
        XCTAssertNil(HudExternalLinks.linkRequest(["type": "open-link", "target": "unknown", "url": "https://example.com"]))
        XCTAssertNotNil(HudExternalLinks.linkRequest(["type": "open-link", "target": "inline", "url": "https://example.com"]))
        XCTAssertNil(HudExternalLinks.linkRequest(["type": "open-link", "target": "inline", "url": "mailto:test@example.com"]))
    }

    @MainActor
    func testTheAppsOwnPageStaysOnItsSchemeAndHost() throws {
        let page = HudPageFiles.page
        XCTAssertTrue(HudExternalLinks.shouldAllowNavigation(to: try XCTUnwrap(URL(string: "jt-hud://app/index.html")), page: page))
        XCTAssertTrue(HudExternalLinks.isTrustedSource(URL(string: "jt-hud://app/index.html"), page: page))
        for address in ["jt-hud://other/index.html", "http://127.0.0.1:5173/", "file:///tmp/index.html", "jt-attachment://file/tmp/notes.pdf"] {
            XCTAssertFalse(HudExternalLinks.shouldAllowNavigation(to: try XCTUnwrap(URL(string: address)), page: page), address)
            XCTAssertFalse(HudExternalLinks.isTrustedSource(URL(string: address), page: page), address)
        }
    }

    @MainActor
    func testNavigationStaysOnThePageOrigin() throws {
        let page = try XCTUnwrap(URL(string: "http://127.0.0.1:5173/"))
        XCTAssertTrue(HudExternalLinks.shouldAllowNavigation(to: try XCTUnwrap(URL(string: "http://127.0.0.1:5173/chat")), page: page))
        for address in ["about:blank", "data:text/html,test"] {
            XCTAssertTrue(HudExternalLinks.shouldAllowNavigation(to: try XCTUnwrap(URL(string: address)), page: page), address)
        }
        for address in ["https://example.com/", "http://127.0.0.1:5174/", "http://user@127.0.0.1:5173/", "file:///tmp/example.txt", "mailto:test@example.com"] {
            XCTAssertFalse(HudExternalLinks.shouldAllowNavigation(to: try XCTUnwrap(URL(string: address)), page: page), address)
        }
        let attachment = try XCTUnwrap(URL(string: "jt-attachment://file/tmp/thread/one/notes.pdf"))
        XCTAssertTrue(HudExternalLinks.shouldAllowNavigation(to: attachment, page: page, inSubframe: true))
        XCTAssertFalse(HudExternalLinks.shouldAllowNavigation(to: attachment, page: page))
        XCTAssertFalse(HudExternalLinks.shouldOpenExternalNavigation(
            try XCTUnwrap(URL(string: "http://127.0.0.1:5174/")),
            navigationType: .backForward,
            buttonNumber: 1))
    }

    @MainActor
    func testExternalOpenRequiresARealLinkClick() throws {
        let webURL = try XCTUnwrap(URL(string: "https://example.com/"))
        let mailURL = try XCTUnwrap(URL(string: "mailto:test@example.com"))
        XCTAssertTrue(HudExternalLinks.shouldOpenExternalNavigation(webURL, navigationType: .linkActivated, buttonNumber: 1))
        XCTAssertTrue(HudExternalLinks.shouldOpenExternalNavigation(mailURL, navigationType: .linkActivated, buttonNumber: 1))
        XCTAssertFalse(HudExternalLinks.shouldOpenExternalNavigation(webURL, navigationType: .linkActivated, buttonNumber: 0))
        XCTAssertFalse(HudExternalLinks.shouldOpenExternalNavigation(mailURL, navigationType: .other, buttonNumber: 1))
        XCTAssertFalse(HudExternalLinks.shouldOpenExternalNavigation(
            try XCTUnwrap(URL(string: "file:///tmp/example.txt")),
            navigationType: .linkActivated,
            buttonNumber: 1))

        XCTAssertEqual(HudExternalLinks.targetlessNavigationAction(for: webURL, navigationType: .linkActivated, buttonNumber: 1), .allow)
        XCTAssertEqual(HudExternalLinks.targetlessNavigationAction(for: mailURL, navigationType: .linkActivated, buttonNumber: 1), .openExternal)
        XCTAssertEqual(HudExternalLinks.targetlessNavigationAction(for: mailURL, navigationType: .linkActivated, buttonNumber: 0), .cancel)
    }

    @MainActor
    func testNewWindowsOpenWebLinksExternallyAndIgnoreEverythingElse() throws {
        let url = try XCTUnwrap(URL(string: "https://example.com/new"))
        XCTAssertEqual(HudExternalLinks.newWindowAction(for: url), .openExternal(url))
        for address in ["about:blank", "file:///tmp/private", "mailto:reader@example.com"] {
            XCTAssertEqual(HudExternalLinks.newWindowAction(for: try XCTUnwrap(URL(string: address))), .ignore, address)
        }
        XCTAssertEqual(HudExternalLinks.newWindowAction(for: nil), .ignore)
    }
}

private final class MenuScriptHandler: NSObject, WKScriptMessageHandler {
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {}
}

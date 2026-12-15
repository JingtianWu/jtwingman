import WebKit
import XCTest
@testable import HUD

@MainActor
final class HudDrawnAreasTests: XCTestCase {
    private final class Loaded: NSObject, WKNavigationDelegate {
        let done = XCTestExpectation()
        func webView(_: WKWebView, didFinish _: WKNavigation!) { done.fulfill() }
    }

    func testAPanelAndADialogCountButNotTheSpaceOrTheDialogsBackdrop() async {
        let page = WKWebView(frame: NSRect(x: 0, y: 0, width: 960, height: 480))
        let loaded = Loaded()
        page.navigationDelegate = loaded
        page.loadHTMLString("""
            <body style="margin:0"><div style="position:fixed;left:0;top:0;width:240px;height:480px"></div>
            <dialog style="position:fixed;margin:0;padding:0;border:0;left:480px;top:96px;width:240px;height:96px"></dialog>
            """, baseURL: nil)
        await fulfillment(of: [loaded.done], timeout: 10)

        let (panel, before) = await areas(page)
        XCTAssertFalse(before)
        XCTAssertEqual(panel.reduce(.null) { $0.union($1) }, CGRect(x: 0, y: 0, width: 240, height: 480))

        _ = try? await page.evaluateJavaScript("document.querySelector('dialog').showModal(); true")
        // The page under a dialog takes no points; the shell keeps off the dialog.
        let (dialog, after) = await areas(page)
        XCTAssertTrue(after)
        XCTAssertTrue(dialog.contains { $0.contains(CGRect(x: 480, y: 96, width: 240, height: 24)) }, "\(dialog)")
        XCTAssertFalse(dialog.contains { $0.intersects(CGRect(x: 300, y: 250, width: 500, height: 200)) }, "\(dialog)")
    }

    private func areas(_ page: WKWebView) async -> ([CGRect], Bool) {
        await withCheckedContinuation { answer in HudDrawnAreas.ask(page) { answer.resume(returning: ($0, $1)) } }
    }
}

import Foundation
import WebKit
import XCTest

/// Computed styles of the page's stylesheets in WebKit, loaded in the order `main.ts` imports them.
@MainActor
final class HudStylesheetTests: XCTestCase {
    func testBlockArtKeepsItsCompactLineHeightInEveryMessage() async throws {
        let art = Array(repeating: "█▀▀▀▀▀█ ▄▀▄ █▀▀▀▀▀█", count: 12).joined(separator: "\n")
        let page = try await StylesheetPage.load(body: """
        <div class="chat-group assistant"><div class="chat-text">
          <div class="code-block-wrapper"><div class="code-block-viewport">
            <pre><code id="assistant" class="markdown-block-art">\(art)</code></pre>
          </div></div>
        </div></div>
        <div class="chat-group user"><div class="chat-text">
          <pre><code id="user" class="markdown-block-art">\(art)</code></pre>
        </div></div>
        """)

        for id in ["assistant", "user"] {
            let fontSize = try await page.pixels("getComputedStyle(document.getElementById('\(id)')).fontSize")
            let lineHeight = try await page.pixels("getComputedStyle(document.getElementById('\(id)')).lineHeight")
            XCTAssertEqual(lineHeight, fontSize * 0.86, accuracy: 0.01, "\(id) block art line height")
        }
    }

    func testCollapsedCodeShowsSevenLinesOfItsOwnLineHeight() async throws {
        let art = Array(repeating: "█▀▀▀▀▀█ ▄▀▄ █▀▀▀▀▀█", count: 12).joined(separator: "\n")
        let code = (1...12).map { "line \($0)" }.joined(separator: "\n")
        let page = try await StylesheetPage.load(body: """
        <div class="chat-group assistant"><div class="chat-text">
          <div class="code-block-wrapper is-collapsible"><div class="code-block-viewport">
            <pre><code id="art" class="markdown-block-art">\(art)</code></pre>
          </div></div>
          <div class="code-block-wrapper is-collapsible"><div class="code-block-viewport">
            <pre><code id="code">\(code)</code></pre>
          </div></div>
        </div></div>
        """)

        for id in ["art", "code"] {
            let lineHeight = try await page.pixels("getComputedStyle(document.getElementById('\(id)')).lineHeight")
            // What shows: the code from its top down to its own clip or the viewport's, whichever is nearer.
            let visible = try await page.pixels("""
            (() => { const code = document.getElementById('\(id)').getBoundingClientRect();
              const viewport = document.getElementById('\(id)').closest('.code-block-viewport').getBoundingClientRect();
              return Math.min(code.bottom, viewport.bottom) - code.top; })()
            """)
            XCTAssertEqual(visible / lineHeight, 7, accuracy: 0.05, "\(id) preview lines")
        }
    }

    func testComposerFadesTheEdgesItMarks() async throws {
        let page = try await StylesheetPage.load(body: """
        <div class="agent-chat__composer-combobox">
          <textarea id="both" data-scroll-fade-top data-scroll-fade-bottom></textarea>
          <textarea id="top" data-scroll-fade-top></textarea>
          <textarea id="none"></textarea>
        </div>
        """)
        let transparent = "rgba(0, 0, 0, 0)"
        func edges(_ id: String) async throws -> (top: Bool, bottom: Bool)? {
            let mask = try await page.string(
                "getComputedStyle(document.getElementById('\(id)')).getPropertyValue('mask-image')"
            )
            guard mask != "none" else { return nil }
            return (
                mask.hasPrefix("linear-gradient(\(transparent) 0px"),
                mask.hasSuffix("\(transparent) 100%)")
            )
        }

        let both = try await edges("both")
        XCTAssertEqual(both?.top, true)
        XCTAssertEqual(both?.bottom, true)
        let top = try await edges("top")
        XCTAssertEqual(top?.top, true)
        XCTAssertEqual(top?.bottom, false)
        let none = try await edges("none")
        XCTAssertNil(none)
    }
}

/// A page holding the HUD's stylesheets and the given markup.
@MainActor
final class StylesheetPage: NSObject, WKNavigationDelegate {
    private let webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 600, height: 800))
    private var loaded: CheckedContinuation<Void, Error>?

    static func load(body: String) async throws -> StylesheetPage {
        let page = StylesheetPage()
        let styles = try stylesheets().joined(separator: "\n")
        page.webView.navigationDelegate = page
        try await withCheckedThrowingContinuation { continuation in
            page.loaded = continuation
            page.webView.loadHTMLString("<html><head><style>\(styles)</style></head><body>\(body)</body></html>", baseURL: nil)
        }
        return page
    }

    /// A CSS pixel value or number from the page.
    func pixels(_ expression: String) async throws -> Double {
        let value = try await webView.evaluateJavaScript("String(\(expression))") as? String ?? ""
        return try XCTUnwrap(Double(value.replacingOccurrences(of: "px", with: "")), "\(expression) = \(value)")
    }

    /// A string value from the page.
    func string(_ expression: String) async throws -> String {
        try await webView.evaluateJavaScript("String(\(expression))") as? String ?? ""
    }

    nonisolated func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        MainActor.assumeIsolated {
            loaded?.resume()
            loaded = nil
        }
    }

    nonisolated func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        MainActor.assumeIsolated {
            loaded?.resume(throwing: error)
            loaded = nil
        }
    }

    /// The page's stylesheets in the order `main.ts` imports them.
    private static func stylesheets() throws -> [String] {
        let source = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../../../../web/src")
            .standardizedFileURL
        let main = try String(contentsOf: source.appendingPathComponent("main.ts"), encoding: .utf8)
        let imports = main.split(separator: "\n").compactMap { line -> String? in
            guard line.hasPrefix("import \"./styles/"), line.hasSuffix(".css\";") else { return nil }
            return String(line.dropFirst("import \"./".count).dropLast("\";".count))
        }
        XCTAssertFalse(imports.isEmpty, "main.ts imports no stylesheets")
        return try imports.map { try String(contentsOf: source.appendingPathComponent($0), encoding: .utf8) }
    }
}

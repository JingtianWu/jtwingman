import AppKit
import WebKit

enum HudTargetlessNavigationAction: Equatable {
    case allow
    case openExternal
    case cancel
}

enum HudNewWindowAction: Equatable {
    case openExternal(URL)
    case ignore
}

/// Links from the page open in the system's apps; the page itself never navigates away or opens windows.
@MainActor
final class HudExternalLinks: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    weak var webView: WKWebView?
    private let page: URL
    /// Shows the file picker for the page and reports whether files were chosen.
    var presentOpenPanel: ((NSOpenPanel, @escaping @MainActor (Bool) -> Void) -> Void)?
    /// Saves the PDF the PDF view's Download button hands over, with the name it suggests.
    var savePDF: ((Data, String) -> Void)?
    /// Opens the stored file a PDF frame shows, as the page's Open does; false when the frame shows
    /// none, and the PDF view opens its own copy.
    var openPDF: ((URL?) -> Bool)?

    init(page: URL) { self.page = page }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "externalLink",
              message.webView === webView,
              message.frameInfo.isMainFrame,
              Self.isTrustedSource(message.frameInfo.request.url, page: page),
              let url = Self.linkRequest(message.body) else { return }
        NSWorkspace.shared.open(url)
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy) -> Void)
    {
        guard let url = navigationAction.request.url else {
            decisionHandler(.allow)
            return
        }
        if navigationAction.targetFrame == nil {
            switch Self.targetlessNavigationAction(
                for: url,
                navigationType: navigationAction.navigationType,
                buttonNumber: navigationAction.buttonNumber)
            {
            case .allow:
                decisionHandler(.allow)
            case .openExternal:
                NSWorkspace.shared.open(url)
                decisionHandler(.cancel)
            case .cancel:
                decisionHandler(.cancel)
            }
            return
        }
        if Self.shouldAllowNavigation(
            to: url, page: page, inSubframe: navigationAction.targetFrame?.isMainFrame == false)
        {
            decisionHandler(.allow)
            return
        }
        if navigationAction.navigationType == .backForward {
            decisionHandler(.cancel)
            return
        }
        if Self.shouldOpenExternalNavigation(
            url,
            navigationType: navigationAction.navigationType,
            buttonNumber: navigationAction.buttonNumber)
        {
            NSWorkspace.shared.open(url)
        }
        decisionHandler(.cancel)
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith _: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures _: WKWindowFeatures) -> WKWebView?
    {
        // The web view asks only for user-allowed new windows; the page cannot open them by itself.
        guard navigationAction.targetFrame == nil else { return nil }
        switch Self.newWindowAction(for: navigationAction.request.url) {
        case let .openExternal(url):
            NSWorkspace.shared.open(url)
        case .ignore:
            break
        }
        return nil
    }

    /// The PDF view's Download button; without this delegate method WebKit does nothing.
    @objc(_webView:saveDataToFile:suggestedFilename:mimeType:originatingURL:)
    func webView(
        _ webView: WKWebView,
        saveDataToFile data: Data,
        suggestedFilename: String,
        mimeType _: String,
        originatingURL _: URL)
    {
        guard webView === self.webView else { return }
        savePDF?(data, suggestedFilename)
    }

    /// The PDF view's open button and its menu's "Open with" write a temporary copy and open it once
    /// allowed. The stored file opens instead, the HUD collapsing first as for the page's Open.
    @objc(_webView:shouldAllowPDFAtURL:toOpenFromFrame:completionHandler:)
    func webView(
        _ webView: WKWebView,
        shouldAllowPDFAtURL _: URL,
        toOpenFromFrame frame: WKFrameInfo,
        completionHandler: @escaping @MainActor @Sendable (Bool) -> Void)
    {
        guard webView === self.webView, let openPDF, openPDF(frame.request.url) else {
            completionHandler(true)
            return
        }
        completionHandler(false)
    }

    /// The page's file input gets the system's file picker; without this delegate method WebKit
    /// drops the request.
    func webView(
        _ webView: WKWebView,
        runOpenPanelWith parameters: WKOpenPanelParameters,
        initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor @Sendable ([URL]?) -> Void)
    {
        guard webView === self.webView, let presentOpenPanel else {
            completionHandler(nil)
            return
        }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.resolvesAliases = true
        presentOpenPanel(panel) { chosen in
            completionHandler(chosen ? panel.urls : nil)
        }
    }

    static func isTrustedSource(_ source: URL?, page: URL) -> Bool {
        guard let source, sameOrigin(source, page), source.user == nil, source.password == nil else { return false }
        let allowedPath = page.path(percentEncoded: true)
        return allowedPath.isEmpty || allowedPath == "/" || source.path(percentEncoded: true).hasPrefix(allowedPath)
    }

    static func linkRequest(_ body: Any) -> URL? {
        guard let payload = body as? [String: Any], payload["type"] as? String == "open-link",
              let raw = payload["url"] as? String, let url = URL(string: raw),
              let target = payload["target"] as? String else { return nil }
        switch target {
        case "inline": return isHTTPURL(url) ? url : nil
        case "external": return isExternalURL(url) ? url : nil
        default: return nil
        }
    }

    static func isHTTPURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              url.host?.isEmpty == false
        else {
            return false
        }
        return true
    }

    static func isExternalURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        if scheme == "http" || scheme == "https" {
            return isHTTPURL(url)
        }
        return scheme == "mailto" || scheme == "tel"
    }

    /// The page stays on its own origin; internal documents are allowed, and a frame inside the
    /// page may show a stored attachment.
    static func shouldAllowNavigation(to url: URL, page: URL, inSubframe: Bool = false) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return true }
        if scheme == "about" || scheme == "blob" || scheme == "data" {
            return true
        }
        if inSubframe && scheme == HudAttachmentFiles.scheme {
            return true
        }
        guard url.user == nil, url.password == nil else { return false }
        return sameOrigin(url, page)
    }

    static func shouldOpenExternalNavigation(
        _ url: URL,
        navigationType: WKNavigationType,
        buttonNumber: Int) -> Bool
    {
        // The web view also labels synthetic anchor.click() as linkActivated. Its
        // action reports button 0; a physical primary click reports 1 here.
        navigationType == .linkActivated && buttonNumber > 0 && isExternalURL(url)
    }

    static func targetlessNavigationAction(
        for url: URL,
        navigationType: WKNavigationType,
        buttonNumber: Int) -> HudTargetlessNavigationAction
    {
        if isHTTPURL(url) {
            return .allow
        }
        if shouldOpenExternalNavigation(url, navigationType: navigationType, buttonNumber: buttonNumber) {
            return .openExternal
        }
        return .cancel
    }

    static func newWindowAction(for url: URL?) -> HudNewWindowAction {
        guard let url, isHTTPURL(url) else { return .ignore }
        return .openExternal(url)
    }

    /// A web page, or the built page JT.app serves itself.
    private static func hasPageOrigin(_ url: URL) -> Bool {
        isHTTPURL(url) || (url.scheme?.lowercased() == HudPageFiles.scheme && url.host?.isEmpty == false)
    }

    private static func sameOrigin(_ lhs: URL, _ rhs: URL) -> Bool {
        hasPageOrigin(lhs) && hasPageOrigin(rhs) &&
            lhs.scheme?.lowercased() == rhs.scheme?.lowercased() &&
            lhs.host?.lowercased() == rhs.host?.lowercased() &&
            effectivePort(lhs) == effectivePort(rhs)
    }

    private static func effectivePort(_ url: URL) -> Int? {
        url.port ?? (url.scheme?.lowercased() == "https" ? 443 : url.scheme?.lowercased() == "http" ? 80 : nil)
    }
}

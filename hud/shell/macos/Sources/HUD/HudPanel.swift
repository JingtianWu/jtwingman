import AppKit
import WebKit

/// The panel must accept typing without behaving like a normal activating app window.
/// Keys nothing uses are dropped silently, and Escape does not close it: the HUD makes no sounds.
private final class TypablePanel: NSPanel {
    override var canBecomeKey: Bool {
        true
    }

    override func noResponder(for eventSelector: Selector) {}

    override func cancelOperation(_ sender: Any?) {}
}

/// The expanded HUD on one display: one window across the display, one page, with the two
/// panels drawn at its edges and nothing in between. The page draws everything seen, so what shows
/// beside its panels is the desktop. One window means one
/// keyboard and one hover state for the whole HUD.
@MainActor
final class HudPanel {
    let panel: NSPanel
    let webView: HudWebView
    let externalLinks: HudExternalLinks
    /// What the page may ask of the backend.
    let gate: PageGate
    private let presses = UserPresses()

    init(page: URL, pageFiles: HudPageFiles?, attachments: HudAttachmentFiles, messageHandler: WKScriptMessageHandler) {
        externalLinks = HudExternalLinks(page: page)
        gate = PageGate(page: page, presses: presses)
        let configuration = WKWebViewConfiguration()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        if let pageFiles {
            configuration.setURLSchemeHandler(pageFiles, forURLScheme: HudPageFiles.scheme)
        }
        configuration.setURLSchemeHandler(attachments, forURLScheme: HudAttachmentFiles.scheme)
        configuration.userContentController.add(externalLinks, name: "externalLink")
        configuration.userContentController.addScriptMessageHandler(attachments, contentWorld: .page, name: "attachment")
        configuration.userContentController.addScriptMessageHandler(
            HudNotificationPage(page: page, notifications: .shared), contentWorld: .page, name: HudNotificationPage.name)
        configuration.userContentController.add(messageHandler, name: "hudReady")
        configuration.userContentController.add(messageHandler, name: "backend")
        configuration.userContentController.add(messageHandler, name: "voice")
        configuration.userContentController.add(messageHandler, name: "presentation")
        webView = HudWebView(frame: .zero, configuration: configuration)
        externalLinks.webView = webView
        attachments.webView = webView
        webView.navigationDelegate = externalLinks
        webView.uiDelegate = externalLinks
        webView.setValue(false, forKey: "drawsBackground")

        // Built to take typing; the factory's panels do not.
        let size = NSSize(width: 1200, height: 600)
        let panel = TypablePanel(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: false)
        panel.isOpaque = false
        panel.backgroundColor = .clear
        // The HUD is always dark, in Light mode too.
        panel.appearance = NSAppearance(named: .darkAqua)
        panel.hasShadow = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        panel.hidesOnDeactivate = false
        panel.isMovable = false
        panel.isFloatingPanel = true
        panel.level = .floating
        panel.becomesKeyOnlyIfNeeded = false
        self.panel = panel

        let content = NSView(frame: NSRect(origin: .zero, size: size))
        webView.frame = content.bounds
        webView.autoresizingMask = [.width, .height]
        content.addSubview(webView)
        panel.contentView = content

        presses.follow(webView)
        webView.load(URLRequest(url: page))
    }

    /// The expanded HUD spans the display's visible area.
    func frame(on screen: NSScreen) -> NSRect {
        screen.visibleFrame
    }

    /// Whether the window takes the mouse at a screen point.
    func takesMouse(at point: NSPoint) -> Bool {
        panel.frame.contains(point) && !panel.ignoresMouseEvents
    }

    /// A screen point in the page's coordinates.
    func pagePoint(_ point: NSPoint) -> NSPoint {
        let frame = panel.frame
        return NSPoint(x: point.x - frame.minX, y: frame.maxY - point.y)
    }
}

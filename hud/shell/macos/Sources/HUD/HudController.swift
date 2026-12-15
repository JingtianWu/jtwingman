import AppKit
import WebKit

/// The HUD across displays: a bar pair on every display, and one expanded HUD that opens
/// on the display whose bar was clicked. Only one display is open at a time.
@MainActor
final class HudController {
    /// How long the HUD takes to fade out when it collapses.
    private static let collapseFade: TimeInterval = 0.16

    private let hud: HudPanel
    private var bars: [EdgeBar] = []
    private var openScreen: NSScreen?
    private var presentation = HudPresentation()
    private var pageIsReady = false
    private var state: HudState = .connecting
    private let outsideDismissal: HudOutsideDismissal
    private let pointer: HudPointerTarget
    private let moveRelay: HudPointerMoves
    private let dim = HudDim()
    private let attachments: HudAttachmentFiles
    private var globalMoveMonitor: Any?
    private var localMoveMonitor: Any?
    private var screenObserver: NSObjectProtocol?
    /// The file picker, while it is up.
    private var openPanel: NSOpenPanel?
    private var handback: HudActivationHandback!
    /// A drag is over the open HUD: the whole window takes it.
    private var dragging = false
    /// The page would take what is dragged if it were released now.
    private var dragOverChat = false
    private var dragEndMonitor: Any?
    /// What the page drew when no dialog was open.
    private var drawnWithoutDialog: [CGRect] = []

    var webView: WKWebView { hud.webView }
    /// What the page may ask of the backend.
    var pageGate: PageGate { hud.gate }

    init(page: URL, pageRoot: URL?, attachmentsRoot: URL, messageHandler: WKScriptMessageHandler) {
        var collapse: () -> Void = {}
        var collapsesOnLeave: () -> Bool = { false }
        var takeMouse: (Bool) -> Void = { _ in }
        let attachments = HudAttachmentFiles(root: attachmentsRoot, page: page)
        self.attachments = attachments
        hud = HudPanel(
            page: page, pageFiles: pageRoot.map(HudPageFiles.init(root:)), attachments: attachments,
            messageHandler: messageHandler)
        // The picker is a sheet on the HUD, drawn by another process: clicks in it are JT's, and
        // while JT is active for it, it holds JT's focus.
        outsideDismissal = HudOutsideDismissal(
            appHoldsFocus: { [hud] in
                NSApp.keyWindow != nil || (hud.panel.attachedSheet != nil && NSApp.isActive)
            },
            collapsesOnLeave: { collapsesOnLeave() },
            ownsPoint: { [hud] point in
                hud.takesMouse(at: point) || hud.panel.attachedSheet?.frame.contains(point) == true
            },
            collapse: { collapse() })
        pointer = HudPointerTarget(
            location: { NSEvent.mouseLocation },
            ask: { [hud] point, answer in
                let page = hud.pagePoint(point)
                hud.webView.evaluateJavaScript("window.hudHitTest(\(page.x), \(page.y))") { result, _ in
                    answer(result as? Bool == true)
                }
            },
            apply: { takeMouse($0) })
        moveRelay = HudPointerMoves(window: hud.panel)
        collapse = { [weak self] in self?.collapse() }
        collapsesOnLeave = { [weak self] in
            guard let self else { return false }
            return self.presentation.panelsOpen && !self.handback.inProgress
        }
        takeMouse = { [weak self] takes in
            guard let self, self.openScreen != nil, !self.dragging else { return }
            self.hud.panel.ignoresMouseEvents = !takes
        }
        handback = HudActivationHandback { [weak self] in
            guard let self, self.presentation.panelsOpen else { return }
            self.hud.panel.makeKeyAndOrderFront(nil)
        }
        attachments.leaveHud = { [weak self] action in
            guard let self else { return action() }
            self.collapse(then: action)
        }
        hud.webView.onDragEnded = { [weak self] in self?.endDrag() }
        hud.externalLinks.presentOpenPanel = { [weak self] panel, done in
            guard let self else { return done(false) }
            self.presentOpenPanel(panel, done: done)
        }
        hud.externalLinks.savePDF = { data, suggestedFilename in
            guard let downloads = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first else { return }
            do {
                try HudDownloads.save(data, suggestedFilename: suggestedFilename, in: downloads)
            } catch {
                log("PDF not saved: \(error.localizedDescription)")
            }
        }
        hud.externalLinks.openPDF = { [attachments] url in
            guard let url, url.scheme == HudAttachmentFiles.scheme, let file = attachments.storedFile(url.path) else {
                return false
            }
            attachments.perform(.open, on: file)
            return true
        }
        rebuildBars()
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.rebuildBars() } }
    }

    /// The bars and the page's Daily Context card show the same state.
    func setState(_ state: HudState) {
        self.state = state
        for bar in bars {
            bar.setState(state)
        }
        sendState()
    }

    private func sendState() {
        guard pageIsReady else { return }
        hud.webView.evaluateJavaScript(state.pageScript) { _, error in
            if let error { log("state update failed: \(error.localizedDescription)") }
        }
    }

    /// The page's panels: `--gap` and `--panel-width` in `tokens.css`.
    private static let panelMargin: CGFloat = 12
    private static let panelWidth: CGFloat = 440

    /// The display's visible area, or what is free between the panels while they are open on it.
    func freeArea(on screen: NSScreen) -> NSRect {
        let visible = screen.visibleFrame
        guard openScreen == screen, presentation.panelsOpen else { return visible }
        let between = visible.insetBy(dx: Self.panelMargin + Self.panelWidth, dy: 0)
        // Too little room there for a drawing: it goes over the panels.
        return between.width >= 480 ? between : visible
    }

    /// What the open HUD covers on a display, as the page draws it: its panels, and a dialog or
    /// mailbox between them. The page is asked only while it is open there.
    func occupied(on screen: NSScreen, answer: @escaping @MainActor ([NSRect]) -> Void) {
        guard openScreen == screen, presentation.panelsOpen else { return answer([]) }
        HudDrawnAreas.ask(hud.webView) { [weak self] areas, dialogOpen in
            guard let self else { return answer([]) }
            // The panels under a dialog are where they were before it.
            if !dialogOpen { self.drawnWithoutDialog = areas }
            let window = self.hud.panel.frame
            answer((areas + (dialogOpen ? self.drawnWithoutDialog : [])).map {
                NSRect(x: window.minX + $0.minX, y: window.maxY - $0.maxY, width: $0.width, height: $0.height)
            })
        }
    }

    /// Displays came or went: bars follow them, and an open display that vanished collapses.
    private func rebuildBars() {
        for bar in bars {
            bar.close()
        }
        bars = NSScreen.screens.flatMap { screen in
            [HudSide.left, .right].map { side in
                EdgeBar(
                    screen: screen, side: side, onClick: { [weak self] in self?.open(on: screen) },
                    onDrag: side == .right ? { [weak self] in self?.openForDrag(on: screen) } : nil)
            }
        }
        for bar in bars {
            bar.setState(state)
        }
        if let openScreen {
            let displayKey = NSDeviceDescriptionKey("NSScreenNumber")
            let displayID = openScreen.deviceDescription[displayKey] as? NSNumber
            if let current = NSScreen.screens.first(where: {
                $0.deviceDescription[displayKey] as? NSNumber == displayID
            }) {
                self.openScreen = current
                hud.panel.setFrame(hud.frame(on: current), display: true)
                if presentation.modalOpen {
                    dim.place(on: current, around: hud.panel.frame)
                }
                updatePresentation()
            } else {
                presentation.collapsePanels()
                self.openScreen = nil
                outsideDismissal.collapsed()
                removePointerMonitors()
                hud.panel.orderOut(nil)
                dim.hide()
                updatePresentation()
            }
        }
        showBars()
    }

    private func showBars() {
        for bar in bars {
            if let openScreen, bar.screen == openScreen, presentation.panelsOpen {
                bar.hide()
            } else {
                bar.show()
            }
        }
    }

    /// Opens on a display, or moves the open HUD to it; the display left behind gets its bars back.
    func open(on screen: NSScreen) {
        if openScreen == screen && presentation.panelsOpen { return }
        let firstPresent = !presentation.panelsOpen
        openScreen = screen
        presentation.openPanels()
        let target = hud.frame(on: screen)
        if firstPresent {
            OverlayPanelFactory.animatePresent(window: hud.panel, from: target.offsetBy(dx: 0, dy: -6), to: target)
        } else {
            hud.panel.setFrame(target, display: true)
            hud.panel.orderFrontRegardless()
            if presentation.modalOpen {
                dim.place(on: screen, around: target)
            }
        }
        updatePresentation()
        // The open HUD takes the keyboard.
        hud.panel.makeKeyAndOrderFront(nil)
        outsideDismissal.opened()
        installPointerMonitors()
        followPointer()
        occupied(on: screen) { _ in }
    }

    /// Opens on the display with the pointer, as the menu bar's Show asks.
    func openWherePointerIs() {
        guard let screen = NSScreen.withPointer else { return }
        open(on: screen)
    }

    /// A file, link, text or picture dragged onto the right bar opens the panels on its display.
    /// While the drag lasts the whole window takes it, so a release where the page does not take it
    /// is refused instead of reaching what is beneath, and such a release collapses the HUD again at
    /// once.
    private func openForDrag(on screen: NSScreen) {
        open(on: screen)
        presentation.setDragOpen(true)
        beginDrag()
        updatePresentation()
    }

    private func beginDrag() {
        dragging = true
        hud.panel.ignoresMouseEvents = false
        guard dragEndMonitor == nil else { return }
        // A drag from another app ends with that app's mouse-up.
        dragEndMonitor = NSEvent.addGlobalMonitorForEvents(matching: .leftMouseUp) { [weak self] _ in
            MainActor.assumeIsolated {
                // Over the page, the drag ends once the page has had its drop.
                guard let self, !self.hud.webView.hostsDrag else { return }
                self.endDrag()
            }
        }
    }

    private func endDrag() {
        guard dragging else { return }
        dragging = false
        OverlayPanelFactory.clearGlobalEventMonitor(&dragEndMonitor)
        let openedByDrag = presentation.dragOpen
        // A release off the window, over the Dock or another display, is no drop on the chat.
        let dropped = dragOverChat && hud.panel.frame.contains(NSEvent.mouseLocation)
        dragOverChat = false
        presentation.setDragOpen(false)
        if openedByDrag && !dropped {
            collapse()
        } else {
            updatePresentation()
            followPointer()
        }
    }

    /// The file picker is a sheet on the HUD. It needs the keyboard, so JT is the active app while
    /// it is up; when it closes, the app that was in front gets activation back.
    private func presentOpenPanel(_ panel: NSOpenPanel, done: @escaping @MainActor (Bool) -> Void) {
        guard presentation.panelsOpen, openPanel == nil else { return done(false) }
        let frontmost = NSWorkspace.shared.frontmostApplication
        let previous = frontmost?.processIdentifier == ProcessInfo.processInfo.processIdentifier ? nil : frontmost
        openPanel = panel
        if #available(macOS 14, *) {
            NSApp.activate()
        } else {
            NSApp.activate(ignoringOtherApps: true)
        }
        panel.beginSheetModal(for: hud.panel) { [weak self] response in
            MainActor.assumeIsolated {
                guard let self else { return done(false) }
                self.openPanel = nil
                if self.presentation.panelsOpen {
                    self.handback.start(previous: previous)
                }
                done(response == .OK)
            }
        }
    }

    /// A message from the page: its collapse arrow, a dialog, changed mouse ownership, or a drag.
    func receive(_ message: [String: Any]) {
        switch (message["type"] as? String, message["open"] as? Bool) {
        case ("collapse", _):
            collapse()
        case ("drag-over-chat", _):
            dragOverChat = message["over"] as? Bool == true
        case ("drag", _):
            if message["active"] as? Bool == true {
                beginDrag()
            } else {
                endDrag()
            }
        case ("modal", let open?):
            guard let fade = message["seconds"] as? Double, let elapsed = message["elapsed"] as? Double
            else { break }
            presentation.setModalOpen(open)
            if open, let openScreen, let color = message["dim"] as? [Double], color.count == 4 {
                dim.show(
                    on: openScreen, around: hud.panel.frame,
                    color: NSColor(srgbRed: color[0], green: color[1], blue: color[2], alpha: color[3]),
                    fade: fade, elapsed: elapsed)
            } else if !open, presentation.panelsOpen {
                // A collapsing HUD fades the dim out with its window.
                dim.hide(fade: fade, elapsed: elapsed)
            }
            followPointer()
        case ("layout", _):
            followPointer()
        default:
            break
        }
    }

    /// A page reload keeps the existing panel visibility.
    func pageReady() {
        pageIsReady = true
        presentation.setModalOpen(false)
        dim.hide()
        if !presentation.panelsOpen {
            openScreen = nil
            hud.panel.orderOut(nil)
            outsideDismissal.collapsed()
            removePointerMonitors()
        }
        updatePresentation()
        sendState()
        followPointer()
    }

    private func updatePresentation() {
        let pageState = HudPagePresentation(panelsOpen: presentation.panelsOpen, dragOpen: presentation.dragOpen)
        showBars()
        guard pageIsReady, let data = try? JSONEncoder().encode(pageState),
              let json = String(data: data, encoding: .utf8) else { return }
        hud.webView.evaluateJavaScript("window.hudPresentation.receive(\(json))") { _, error in
            if let error { log("presentation update failed: \(error.localizedDescription)") }
        }
    }

    /// Collapses the HUD; `then` runs once it is out of sight, for an action that brings another
    /// app forward, which would otherwise open under the floating HUD.
    func collapse(then action: (@MainActor () -> Void)? = nil) {
        guard presentation.panelsOpen else {
            action?()
            return
        }
        presentation.collapsePanels()
        outsideDismissal.collapsed()
        openScreen = nil
        removePointerMonitors()
        dragging = false
        dragOverChat = false
        OverlayPanelFactory.clearGlobalEventMonitor(&dragEndMonitor)
        openPanel?.cancel(nil)
        handback.cancel()
        hud.panel.ignoresMouseEvents = false
        dim.hide(fade: Self.collapseFade, timing: CAMediaTimingFunction(name: .easeOut))
        // A dialog's dim fades out with the HUD; the HUD then fades in place, under the dim's
        // cut-out. Hide only if the HUD was not opened again while the animation ran.
        OverlayPanelFactory.animateDismiss(
            window: hud.panel, offsetX: 0, offsetY: presentation.modalOpen ? 0 : -6, duration: Self.collapseFade
        ) { [weak self] in
            if let self, !self.presentation.panelsOpen {
                self.hud.panel.orderOut(nil)
                self.updatePresentation()
            }
            action?()
        }
        showBars()
    }

    // The window spans the display, but only what the page draws is the HUD: elsewhere it
    // ignores the mouse, so clicks there reach what is beneath and count as clicks outside.
    private func installPointerMonitors() {
        guard globalMoveMonitor == nil, localMoveMonitor == nil else { return }
        let moves: NSEvent.EventTypeMask = [.mouseMoved, .leftMouseDragged]
        globalMoveMonitor = NSEvent.addGlobalMonitorForEvents(matching: moves) { [weak self] event in
            MainActor.assumeIsolated {
                self?.moveRelay.relay(event)
                self?.followPointer()
            }
        }
        localMoveMonitor = NSEvent.addLocalMonitorForEvents(matching: moves) { [weak self] event in
            MainActor.assumeIsolated { self?.followPointer() }
            return event
        }
    }

    private func followPointer() {
        guard openScreen != nil else { return }
        pointer.follow()
    }

    private func removePointerMonitors() {
        OverlayPanelFactory.clearGlobalEventMonitor(&globalMoveMonitor)
        OverlayPanelFactory.clearGlobalEventMonitor(&localMoveMonitor)
    }
}

import AppKit

/// Collapses the open HUD when the user leaves JT, by keyboard focus and by clicks, under one
/// condition.
///
/// Focus: one runloop after one of JT's windows resigns key, AppKit has handed key status to its
/// destination; if none of JT's windows holds it, focus went elsewhere. A JT window such as the
/// spelling panel counts as JT's. Clicks: a click outside JT's panels leaves JT even when it moves
/// no focus, such as a click on the desktop while Finder is already in front. System text popups
/// are drawn over JT's panels, so clicks on them are JT's.
///
/// The emoji picker takes key from JT without activating any app, and its window appears only
/// after JT has lost key, so it is recognized by its request: the Emoji & Symbols menu action or
/// a lone Fn tap. It holds focus for a moment after the request and then while its window is on
/// screen. Another app activating always leaves JT: the picker never activates one.
@MainActor
final class HudOutsideDismissal {
    typealias GlobalMonitorInstaller = (NSEvent.EventTypeMask, @escaping (NSEvent) -> Void) -> Any?
    typealias LocalMonitorInstaller = (NSEvent.EventTypeMask, @escaping (NSEvent) -> NSEvent?) -> Any?
    typealias MonitorClearer = @MainActor (inout Any?) -> Void

    /// How long a picker request holds focus before the picker's window must be on screen.
    static let pickerRequestHold: TimeInterval = 1

    private let appHoldsFocus: @MainActor () -> Bool
    private let collapsesOnLeave: @MainActor () -> Bool
    private let ownsPoint: @MainActor (NSPoint) -> Bool
    private let pickerFrames: @MainActor () -> [NSRect]
    private let collapse: @MainActor () -> Void
    private let globalMonitorInstaller: GlobalMonitorInstaller
    private let monitorClearer: MonitorClearer
    private var observers: [NSObjectProtocol] = []
    private var keyMonitor: Any?
    private var clickMonitor: Any?
    /// Changes with every opening and collapse, so a check queued for one presentation never
    /// closes a later one.
    private var presentation = 0
    /// Changes with every picker request, so only the latest one's hold ends it.
    private var pickerRequest = 0
    private var pickerRequested = false
    /// Fn is down with no other modifier or key since it went down.
    private var fnAlone = false

    init(
        center: NotificationCenter = .default,
        workspaceCenter: NotificationCenter = NSWorkspace.shared.notificationCenter,
        globalMonitorInstaller: @escaping GlobalMonitorInstaller = { mask, handler in
            NSEvent.addGlobalMonitorForEvents(matching: mask, handler: handler)
        },
        localMonitorInstaller: LocalMonitorInstaller = { mask, handler in
            NSEvent.addLocalMonitorForEvents(matching: mask, handler: handler)
        },
        monitorClearer: @escaping MonitorClearer = { monitor in
            OverlayPanelFactory.clearGlobalEventMonitor(&monitor)
        },
        appHoldsFocus: @escaping @MainActor () -> Bool = { NSApp.keyWindow != nil },
        pickerFrames: @escaping @MainActor () -> [NSRect] = { HudOutsideDismissal.characterPaletteFrames() },
        collapsesOnLeave: @escaping @MainActor () -> Bool,
        ownsPoint: @escaping @MainActor (NSPoint) -> Bool,
        collapse: @escaping @MainActor () -> Void
    ) {
        self.appHoldsFocus = appHoldsFocus
        self.collapsesOnLeave = collapsesOnLeave
        self.ownsPoint = ownsPoint
        self.pickerFrames = pickerFrames
        self.collapse = collapse
        self.globalMonitorInstaller = globalMonitorInstaller
        self.monitorClearer = monitorClearer
        observers.append(center.addObserver(
            forName: NSWindow.didResignKeyNotification, object: nil, queue: nil
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.checkSoon(pickerMayHoldFocus: true) }
        })
        observers.append(center.addObserver(
            forName: NSMenu.didSendActionNotification, object: nil, queue: nil
        ) { [weak self] note in
            let item = note.userInfo?["MenuItem"] as? NSMenuItem
            let opensPicker = item?.action == #selector(NSApplication.orderFrontCharacterPalette(_:))
            MainActor.assumeIsolated { if opensPicker { self?.pickerWasRequested() } }
        })
        observers.append(workspaceCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: nil
        ) { [weak self] note in
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            let otherApp = app?.processIdentifier != ProcessInfo.processInfo.processIdentifier
            MainActor.assumeIsolated { if otherApp { self?.checkSoon(pickerMayHoldFocus: false) } }
        })
        keyMonitor = localMonitorInstaller([.flagsChanged, .keyDown]) { [weak self] event in
            MainActor.assumeIsolated { self?.observeKey(event) }
            return event
        }
    }

    /// The HUD opened: clicks outside it are watched from now on.
    func opened() {
        presentation += 1
        guard clickMonitor == nil else { return }
        let clicks: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        clickMonitor = globalMonitorInstaller(clicks) { [weak self] _ in
            MainActor.assumeIsolated { self?.clicked(at: NSEvent.mouseLocation) }
        }
    }

    /// The HUD collapsed: nothing it queued or watched can close it again.
    func collapsed() {
        presentation += 1
        monitorClearer(&clickMonitor)
    }

    /// Another app's click. The global monitor sees no clicks in JT's own windows.
    private func clicked(at point: NSPoint) {
        guard collapsesOnLeave(), !ownsPoint(point),
              !pickerFrames().contains(where: { $0.contains(point) })
        else { return }
        collapse()
    }

    private func checkSoon(pickerMayHoldFocus: Bool) {
        let scheduled = presentation
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                self?.check(scheduled, pickerMayHoldFocus: pickerMayHoldFocus)
            }
        }
    }

    private func check(_ scheduled: Int, pickerMayHoldFocus: Bool) {
        guard presentation == scheduled, collapsesOnLeave(), !appHoldsFocus() else { return }
        if pickerMayHoldFocus, pickerRequested || !pickerFrames().isEmpty { return }
        collapse()
    }

    private func pickerWasRequested() {
        pickerRequest += 1
        pickerRequested = true
        let request = pickerRequest
        let scheduled = presentation
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.pickerRequestHold) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.pickerRequest == request else { return }
                self.pickerRequested = false
                self.check(scheduled, pickerMayHoldFocus: true)
            }
        }
    }

    /// A Fn press and release with nothing else in between asks for the picker; Control+Fn and
    /// Fn during a talk hold do not.
    private func observeKey(_ event: NSEvent) {
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask).subtracting(.capsLock)
        let fnKey = event.type == .flagsChanged && event.keyCode == 63
        if fnKey, flags == .function {
            fnAlone = true
        } else if fnKey, flags.isEmpty, fnAlone {
            fnAlone = false
            pickerWasRequested()
        } else {
            fnAlone = false
        }
    }

    /// The on-screen windows of the Character Palette, which shows the emoji picker, in AppKit's
    /// screen coordinates.
    static func characterPaletteFrames() -> [NSRect] {
        let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]] ?? []
        let primaryHeight = NSScreen.screens.first?.frame.maxY ?? 0
        return info.compactMap { window in
            guard let pid = window[kCGWindowOwnerPID as String] as? pid_t,
                  NSRunningApplication(processIdentifier: pid)?.bundleIdentifier == "com.apple.CharacterPaletteIM",
                  let bounds = window[kCGWindowBounds as String] as? NSDictionary,
                  let rect = CGRect(dictionaryRepresentation: bounds)
            else { return nil }
            return NSRect(x: rect.minX, y: primaryHeight - rect.maxY, width: rect.width, height: rect.height)
        }
    }
}

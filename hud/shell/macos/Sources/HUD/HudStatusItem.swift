import AppKit

/// JT's item in the menu bar. JT has no Dock icon or app menu, so this is where a JT opened from
/// Finder is shown and quit: a left click shows JT, a right click or Control-click opens the menu.
@MainActor
final class HudStatusItem: NSObject, NSMenuDelegate {
    private var statusItem: NSStatusItem?
    let menu = NSMenu()
    private var clickMonitor: Any?
    private let show: () -> Void
    private let allowInLoginItems: () -> Void
    private let loginItemsItem: NSMenuItem

    init(show: @escaping () -> Void, allowInLoginItems: @escaping () -> Void = {}) {
        self.show = show
        self.allowInLoginItems = allowInLoginItems
        loginItemsItem = NSMenuItem(
            title: "Allow JT in Login Items…", action: #selector(openLoginItems(_:)), keyEquivalent: "")
        super.init()
        menu.autoenablesItems = false
        menu.delegate = self
        let showItem = menu.addItem(withTitle: "Show JT", action: #selector(showHud(_:)), keyEquivalent: "")
        showItem.target = self
        // Shown while macOS waits for the user to allow JT's background agent.
        loginItemsItem.target = self
        loginItemsItem.isHidden = true
        menu.addItem(loginItemsItem)
        menu.addItem(.separator())
        let quitItem = menu.addItem(withTitle: "Quit JT", action: #selector(quit(_:)), keyEquivalent: "q")
        quitItem.target = self
    }

    /// Whether the menu offers to open Login Items, where the user allows JT's background agent.
    var offersLoginItems: Bool {
        get { !loginItemsItem.isHidden }
        set { loginItemsItem.isHidden = !newValue }
    }

    func start() {
        guard statusItem == nil else { return }
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusItem = item
        installButton(in: item)
    }

    func stop() {
        if let clickMonitor {
            NSEvent.removeMonitor(clickMonitor)
            self.clickMonitor = nil
        }
        guard let statusItem else { return }
        self.statusItem = nil
        NSStatusBar.system.removeStatusItem(statusItem)
    }

    func menuDidClose(_ menu: NSMenu) {
        guard menu === self.menu else { return }
        // Leaving the menu attached makes subsequent left clicks open AppKit's menu.
        statusItem?.menu = nil
    }

    /// Accessibility/keyboard activation path; pointer clicks are consumed by the
    /// local event monitor below, so an action firing here has no mouse event.
    @objc private func handleStatusClick(_: Any?) {
        show()
    }

    private func installButton(in item: NSStatusItem) {
        guard let button = item.button else { return }
        button.title = "JT"
        button.target = self
        button.action = #selector(handleStatusClick(_:))
        installClickMonitor()
    }

    /// NSControl's send-action mask ignores right mouse buttons, so a local
    /// monitor owns pointer routing: left shows JT, right the menu.
    private func installClickMonitor() {
        guard clickMonitor == nil else { return }
        clickMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) { [weak self] event in
            guard let self, let button = self.statusItem?.button,
                  let window = button.window, event.windowNumber == window.windowNumber
            else { return event }
            let point = button.convert(event.locationInWindow, from: nil)
            guard button.bounds.contains(point) else { return event }
            if event.type == .rightMouseDown || event.modifierFlags.contains(.control) {
                self.presentMenu()
            } else {
                self.show()
            }
            return nil
        }
    }

    private func presentMenu() {
        guard let item = statusItem, let button = item.button else { return }
        item.menu = menu
        button.performClick(nil)
    }

    @objc private func showHud(_: Any?) {
        show()
    }

    @objc private func openLoginItems(_: Any?) {
        allowInLoginItems()
    }

    @objc private func quit(_: Any?) {
        // Terminating from inside the menu's tracking loop would run AppKit's shutdown there.
        NSApp.perform(#selector(NSApplication.terminate(_:)), with: nil, afterDelay: 0, inModes: [.common])
    }
}

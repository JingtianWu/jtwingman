import AppKit

/// JT is not the active app while the HUD is open, so macOS gives most pointer moves over the HUD
/// to the app in front, and the web view, which updates hover only on the moves it receives, keeps
/// highlighting what the pointer has left. A move given to another app where the window takes the
/// mouse is handed to the window as well; the window passes it to the web view's tracking area,
/// since the pointer is inside it. Moves macOS gives to JT reach the web view on their own.
@MainActor
struct HudPointerMoves {
    let window: NSWindow
    /// The window in front at a screen point, of any app.
    var frontmostWindow: (NSPoint) -> Int = { NSWindow.windowNumber(at: $0, belowWindowWithWindowNumber: 0) }
    /// The height of the display with the menu bar, where global coordinates turn upside down.
    var primaryHeight: () -> CGFloat = { NSScreen.screens.first?.frame.maxY ?? 0 }
    var send: (NSEvent) -> Void

    init(window: NSWindow) {
        self.window = window
        send = { [window] in window.sendEvent($0) }
    }

    /// A move another app received, seen by a global monitor.
    func relay(_ event: NSEvent) {
        if let move = move(for: event) {
            send(move)
        }
    }

    /// The move for the window, or nil where the window does not take the mouse or another window
    /// is in front of it.
    private func move(for event: NSEvent) -> NSEvent? {
        // A global event's location is in the other app's window; its CGEvent has the screen point.
        guard event.type == .mouseMoved, let cgEvent = event.cgEvent else { return nil }
        let point = Self.screenPoint(cgEvent.location, primaryHeight: primaryHeight())
        guard window.isVisible, !window.ignoresMouseEvents, window.frame.contains(point),
              frontmostWindow(point) == window.windowNumber
        else { return nil }
        return NSEvent.mouseEvent(
            with: .mouseMoved, location: window.convertPoint(fromScreen: point),
            modifierFlags: event.modifierFlags, timestamp: event.timestamp,
            windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0)
    }

    /// A global point (origin at the top left of the display with the menu bar) on AppKit's screen.
    private static func screenPoint(_ global: CGPoint, primaryHeight: CGFloat) -> NSPoint {
        NSPoint(x: global.x, y: primaryHeight - global.y)
    }
}

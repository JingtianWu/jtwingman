import AppKit

/// Over the open HUD, the page decides from what it draws under the pointer whether the window
/// takes the mouse; elsewhere clicks reach the apps beneath. The page sees pointer moves only
/// while its window holds the keyboard, so the shell follows the pointer and asks the page.
@MainActor
final class HudPointerTarget {
    typealias Ask = (NSPoint, @escaping @MainActor (Bool) -> Void) -> Void

    private let location: () -> NSPoint
    private let ask: Ask
    private let apply: (Bool) -> Void
    private var asking = false
    private var askAgain = false

    init(location: @escaping () -> NSPoint, ask: @escaping Ask, apply: @escaping (Bool) -> Void) {
        self.location = location
        self.ask = ask
        self.apply = apply
    }

    /// Asks about the pointer's point. An answer is applied only while the pointer is still there
    /// and nothing changed in the meantime; otherwise the current point is asked again.
    func follow() {
        guard !asking else {
            askAgain = true
            return
        }
        let point = location()
        asking = true
        ask(point) { [weak self] takesMouse in
            guard let self else { return }
            self.asking = false
            if self.askAgain || self.location() != point {
                self.askAgain = false
                self.follow()
            } else {
                self.apply(takesMouse)
            }
        }
    }
}

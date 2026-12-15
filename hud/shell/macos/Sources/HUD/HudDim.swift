import AppKit
import QuartzCore

/// The dim around the HUD while a dialog is open. The page dims JT's own window; this panel dims
/// the rest of the display, menu bar and Dock included, in the page's colour and in step with
/// its fade, so the two read as one. Every click passes through it.
@MainActor
final class HudDim {
    /// The page fades its dim in and out with CSS `ease`.
    private static let ease = CAMediaTimingFunction(controlPoints: 0.25, 0.1, 0.25, 1)

    let panel: NSPanel
    private let view = HudDimView()
    /// Changes with every show and hide, so a finished fade-out never hides a later show.
    private var generation = 0

    /// Tests pass a panel type that never reaches the display.
    init(panelType: NSPanel.Type = NSPanel.self) {
        panel = OverlayPanelFactory.makePanel(
            contentRect: .zero,
            level: .screenSaver,
            hasShadow: false,
            panelType: panelType)
        panel.ignoresMouseEvents = true
        panel.animationBehavior = .none
        view.wantsLayer = true
        panel.contentView = view
    }

    /// Fades in with the page's dim, which is `elapsed` seconds into its `fade`.
    func show(on screen: NSScreen, around hole: NSRect, color: NSColor, fade: TimeInterval, elapsed: TimeInterval) {
        generation += 1
        view.color = color
        place(on: screen, around: hole)
        // A collapse may be fading the panel out.
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0
            panel.animator().alphaValue = 1
        }
        follow(to: 1, fade: fade, elapsed: elapsed)
        panel.orderFrontRegardless()
    }

    /// Keeps the dim on the display and around the window the HUD now has.
    func place(on screen: NSScreen, around hole: NSRect) {
        panel.setFrame(screen.frame, display: false)
        view.hole = NSRect(
            x: hole.minX - screen.frame.minX, y: hole.minY - screen.frame.minY,
            width: hole.width, height: hole.height)
    }

    /// Fades out with the page's dim, which is `elapsed` seconds into its `fade`.
    func hide(fade: TimeInterval, elapsed: TimeInterval) {
        guard panel.isVisible else { return }
        generation += 1
        let hiding = generation
        follow(to: 0, fade: fade, elapsed: elapsed) { [weak self] in
            guard let self, self.generation == hiding else { return }
            self.panel.orderOut(nil)
        }
    }

    func hide() {
        guard panel.isVisible else { return }
        generation += 1
        panel.orderOut(nil)
    }

    /// Fades out with the HUD window as it collapses.
    func hide(fade: TimeInterval, timing: CAMediaTimingFunction) {
        guard panel.isVisible else { return }
        generation += 1
        let hiding = generation
        NSAnimationContext.runAnimationGroup { context in
            context.duration = fade
            context.timingFunction = timing
            panel.animator().alphaValue = 0
        } completionHandler: {
            Task { @MainActor [weak self] in
                guard let self, self.generation == hiding else { return }
                self.panel.orderOut(nil)
            }
        }
    }

    /// Plays the page's fade on the same curve from the point the page has reached, so the two
    /// dims change together however late the page's message arrives.
    private func follow(
        to alpha: CGFloat, fade: TimeInterval, elapsed: TimeInterval,
        completion: (@MainActor () -> Void)? = nil)
    {
        let layer = view.layer!
        CATransaction.begin()
        CATransaction.setCompletionBlock {
            Task { @MainActor in completion?() }
        }
        view.alphaValue = alpha
        if elapsed < fade {
            let animation = CABasicAnimation(keyPath: "opacity")
            animation.fromValue = 1 - alpha
            animation.toValue = alpha
            animation.duration = fade
            animation.timingFunction = Self.ease
            animation.beginTime = layer.convertTime(CACurrentMediaTime(), from: nil) - elapsed
            layer.add(animation, forKey: "fade")
        } else {
            layer.removeAnimation(forKey: "fade")
        }
        CATransaction.commit()
    }
}

final class HudDimView: NSView {
    var color = NSColor.clear {
        didSet { needsDisplay = true }
    }

    var hole = NSRect.zero {
        didSet { needsDisplay = true }
    }

    override func draw(_ dirtyRect: NSRect) {
        let dim = NSBezierPath(rect: bounds)
        dim.appendRect(hole)
        dim.windingRule = .evenOdd
        color.setFill()
        dim.fill()
    }
}

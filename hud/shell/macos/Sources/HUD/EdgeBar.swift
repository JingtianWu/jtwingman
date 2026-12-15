import AppKit
import QuartzCore

enum HudSide {
    case left, right
}

/// The collapsed HUD on one edge of one display: a thin gold bar that shows JT's state, with room
/// beside it for its glow. Hover highlights it; a click opens the panels on that display.
@MainActor
final class EdgeBar {
    static let width: CGFloat = 12
    static let height: CGFloat = 156

    let screen: NSScreen
    let side: HudSide
    let panel: NSPanel
    private let view: EdgeBarView

    init(screen: NSScreen, side: HudSide, onClick: @escaping () -> Void, onDrag: (() -> Void)? = nil) {
        self.screen = screen
        self.side = side
        let visible = screen.visibleFrame
        let x = side == .left ? visible.minX : visible.maxX - EdgeBar.width
        let frame = NSRect(
            x: x, y: visible.midY - EdgeBar.height / 2, width: EdgeBar.width, height: EdgeBar.height)
        panel = OverlayPanelFactory.makePanel(
            contentRect: frame, level: NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1),
            hasShadow: false)
        // Set explicitly, a window also takes clicks on its transparent pixels: the failed bar is
        // only an outline, and its middle would otherwise pass clicks to the app beneath.
        panel.ignoresMouseEvents = false
        view = EdgeBarView(side: side, onClick: onClick, onDrag: onDrag)
        view.frame = NSRect(origin: .zero, size: frame.size)
        panel.contentView = view
    }

    func show() { panel.orderFrontRegardless() }
    func hide() { panel.orderOut(nil) }
    func close() { panel.orderOut(nil); panel.close() }

    func setState(_ state: HudState) { view.setState(state) }
}

/// How the bar shows a state, in the page's golds (`web/src/styles/tokens.css`). Waiting states
/// pulse (`HudState.pulses`), and a failure is an outline (`HudState.outlined`).
struct EdgeBarLook: Equatable {
    let color: NSColor
    /// How strongly the bar glows, from 0 to 1.
    let glow: CGFloat

    init(_ state: HudState) {
        switch state {
        case .connecting: (color, glow) = (Self.rgb(0x8F, 0x7A, 0x2E), 0)
        case .idle: (color, glow) = (Self.rgb(0xC9, 0xA2, 0x27), 0.35)
        case .listening: (color, glow) = (Self.rgb(0xE0, 0xBC, 0x3D), 0.9)
        case .thinking: (color, glow) = (Self.rgb(0xE0, 0xBC, 0x3D), 0.55)
        case .speaking: (color, glow) = (Self.rgb(0xF0, 0xE5, 0xBB), 1)
        case .failed: (color, glow) = (Self.rgb(0xDA, 0x56, 0x4F), 0)
        }
    }

    private static func rgb(_ red: Int, _ green: Int, _ blue: Int) -> NSColor {
        NSColor(
            srgbRed: CGFloat(red) / 255, green: CGFloat(green) / 255, blue: CGFloat(blue) / 255, alpha: 1)
    }
}

/// Draws the bar against its edge, tracking the pointer for the highlight. A bar given
/// `onDrag` opens the panels when something the chat can take is dragged onto it.
final class EdgeBarView: NSView {
    /// Files, including those other apps promise such as a web page's image, links, text and
    /// pictures.
    static let dragTypes: [NSPasteboard.PasteboardType] =
        [.fileURL, .URL, .string, .tiff, .png]
        + NSFilePromiseReceiver.readableDraggedTypes.map { NSPasteboard.PasteboardType($0) }

    private let side: HudSide
    private let onClick: () -> Void
    private let onDrag: (() -> Void)?
    private var state: HudState = .connecting
    private var hovering = false
    private var tracking: NSTrackingArea?

    init(side: HudSide, onClick: @escaping () -> Void, onDrag: (() -> Void)? = nil) {
        self.side = side
        self.onClick = onClick
        self.onDrag = onDrag
        super.init(frame: .zero)
        wantsLayer = true
        if onDrag != nil {
            registerForDraggedTypes(Self.dragTypes)
        }
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard let onDrag else { return [] }
        onDrag()
        return .copy
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    func setState(_ state: HudState) {
        self.state = state
        needsDisplay = true
        updatePulse()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking {
            removeTrackingArea(tracking)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeAlways, .mouseEnteredAndExited, .inVisibleRect],
            owner: self,
            userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) {
        hovering = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovering = false
        needsDisplay = true
    }

    override func mouseDown(with event: NSEvent) {
        onClick()
    }

    override func draw(_ dirtyRect: NSRect) {
        let look = EdgeBarLook(state)
        let color = hovering ? look.color.highlight(withLevel: 0.25) ?? look.color : look.color
        let path = barPath(width: hovering ? 6 : 4)
        if state.outlined {
            color.setStroke()
            path.lineWidth = 1
            path.stroke()
            return
        }
        NSGraphicsContext.saveGraphicsState()
        if look.glow > 0 {
            let glow = NSShadow()
            glow.shadowColor = color.withAlphaComponent(0.6 * look.glow)
            glow.shadowBlurRadius = 8
            glow.shadowOffset = .zero
            glow.set()
        }
        color.setFill()
        path.fill()
        NSGraphicsContext.restoreGraphicsState()
    }

    /// The bar, flat against the display's edge and rounded on its inner side. An outline is drawn
    /// half a point in, so that all of it shows.
    private func barPath(width: CGFloat) -> NSBezierPath {
        let inset: CGFloat = state.outlined ? 0.5 : 0
        let radius: CGFloat = 2
        let edge = side == .left ? bounds.minX + inset : bounds.maxX - inset
        let inner = side == .left ? bounds.minX + width - inset : bounds.maxX - width + inset
        let bottom = bounds.minY + 4
        let top = bounds.maxY - 4
        let path = NSBezierPath()
        path.move(to: NSPoint(x: edge, y: bottom))
        path.appendArc(from: NSPoint(x: inner, y: bottom), to: NSPoint(x: inner, y: top), radius: radius)
        path.appendArc(from: NSPoint(x: inner, y: top), to: NSPoint(x: edge, y: top), radius: radius)
        path.line(to: NSPoint(x: edge, y: top))
        path.close()
        return path
    }

    private func updatePulse() {
        guard let layer else { return }
        layer.removeAnimation(forKey: "pulse")
        // Colour and glow still tell the states apart without the pulse.
        guard state.pulses, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else {
            layer.opacity = 1
            return
        }
        let pulse = CABasicAnimation(keyPath: "opacity")
        pulse.fromValue = 1
        pulse.toValue = 0.4
        pulse.duration = 0.9
        pulse.autoreverses = true
        pulse.repeatCount = .infinity
        layer.add(pulse, forKey: "pulse")
    }
}

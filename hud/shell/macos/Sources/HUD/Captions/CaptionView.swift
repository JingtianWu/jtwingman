import AppKit

/// The caption's look: the HUD's raised surface, with words in Avenir Next.
enum CaptionStyle {
    /// Room around the caption for its glow.
    static let outset: CGFloat = 20
    static let radius: CGFloat = 16
    private static let side: CGFloat = 24
    private static let top: CGFloat = 14
    private static let line: CGFloat = 27

    static func height(lines: Int) -> CGFloat { CGFloat(lines) * line + 2 * top }

    static func text(_ text: String, contrast: Bool) -> NSAttributedString {
        let style = NSMutableParagraphStyle()
        style.alignment = .center
        style.minimumLineHeight = line
        style.maximumLineHeight = line
        // Lines already on the display keep their words as more come.
        style.lineBreakStrategy = []
        let font = NSFont(name: "AvenirNext-Medium", size: 19) ?? .systemFont(ofSize: 19, weight: .medium)
        return NSAttributedString(string: text, attributes: [
            .font: font, .paragraphStyle: style, .baselineOffset: 2,
            .foregroundColor: contrast
                ? NSColor.white : NSColor(srgbRed: 230 / 255, green: 216 / 255, blue: 165 / 255, alpha: 1),
        ])
    }

    /// The caption's size for a text, or nil when it needs more lines than there is room for.
    static func size(_ text: String, in place: CaptionPlace) -> CGSize? {
        let room = CGSize(width: place.frame.width - 2 * side, height: .greatestFiniteMagnitude)
        let bounds = Self.text(text, contrast: false).boundingRect(with: room, options: .usesLineFragmentOrigin)
        let lines = Int((bounds.height / line).rounded())
        guard lines <= place.lines, bounds.width <= room.width + 1 else { return nil }
        return CGSize(width: min(place.frame.width, ceil(bounds.width) + 2 * side), height: height(lines: max(1, lines)))
    }

    static func draw(_ text: String, in box: CGRect, contrast: Bool) {
        let shape = NSBezierPath(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), xRadius: radius, yRadius: radius)
        NSGraphicsContext.saveGraphicsState()
        let glow = NSShadow()
        glow.shadowColor = NSColor(srgbRed: 201 / 255, green: 162 / 255, blue: 39 / 255, alpha: 0.22)
        glow.shadowBlurRadius = 16
        glow.set()
        NSColor(srgbRed: 17 / 255, green: 17 / 255, blue: 15 / 255, alpha: contrast ? 1 : 0.96).setFill()
        shape.fill()
        NSGraphicsContext.restoreGraphicsState()
        shape.lineWidth = contrast ? 2 : 1
        (contrast
            ? NSColor(srgbRed: 224 / 255, green: 188 / 255, blue: 61 / 255, alpha: 1)
            : NSColor(srgbRed: 113 / 255, green: 96 / 255, blue: 34 / 255, alpha: 1)).setStroke()
        shape.stroke()
        // The room a line was measured in, so it breaks where it did then.
        Self.text(text, contrast: contrast).draw(
            with: box.insetBy(dx: side - 1, dy: top), options: .usesLineFragmentOrigin)
    }
}

final class CaptionView: NSView {
    var text = "" {
        didSet { needsDisplay = true }
    }

    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        CaptionStyle.draw(
            text, in: bounds.insetBy(dx: CaptionStyle.outset, dy: CaptionStyle.outset),
            contrast: NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast)
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .staticText }
    override func accessibilityLabel() -> String? { "JT's caption" }
    override func accessibilityValue() -> Any? { text }
}

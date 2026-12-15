import AppKit

/// JT's look for sketches: near-black surfaces, gold lines and cut corners.
enum SketchStyle {
    static let surface = NSColor(srgbRed: 5 / 255, green: 5 / 255, blue: 5 / 255, alpha: 1)
    static let gold = NSColor(srgbRed: 201 / 255, green: 162 / 255, blue: 39 / 255, alpha: 1)
    static let goldHot = NSColor(srgbRed: 236 / 255, green: 201 / 255, blue: 78 / 255, alpha: 1)
    static let textPrimary = NSColor(srgbRed: 238 / 255, green: 226 / 255, blue: 182 / 255, alpha: 1)
    static let textDim = NSColor(srgbRed: 158 / 255, green: 146 / 255, blue: 102 / 255, alpha: 1)
    static let good = NSColor(srgbRed: 78 / 255, green: 196 / 255, blue: 140 / 255, alpha: 1)
    static let bad = NSColor(srgbRed: 226 / 255, green: 92 / 255, blue: 82 / 255, alpha: 1)

    static func line(_ tone: SketchMark.Tone) -> NSColor {
        switch tone {
        case .main: gold
        case .strong: goldHot
        case .quiet: textDim
        case .good: good
        case .bad: bad
        }
    }

    static func text(_ tone: SketchMark.Tone) -> NSColor {
        switch tone {
        case .main: textPrimary
        case .strong: goldHot
        case .quiet: textDim
        case .good: good
        case .bad: bad
        }
    }

    /// Avenir Next comes with macOS; the system's font stands in where it is missing.
    static func font(_ size: CGFloat, bold: Bool) -> CTFont {
        let name = bold ? "AvenirNext-DemiBold" : "AvenirNext-Medium"
        let font = NSFont(name: name, size: size) ?? .systemFont(ofSize: size, weight: bold ? .semibold : .medium)
        return font as CTFont
    }
}

/// Text laid out in lines around an anchor, in the board's units.
struct SketchText {
    struct Line {
        let line: CTLine
        let origin: CGPoint
        let width: CGFloat
    }

    let lines: [Line]
    let frame: CGRect
    let letters: Int
    private let ascent: CGFloat
    private let descent: CGFloat

    /// Lays `text` out in at most `maxLines` lines no wider than `width`, smaller if it must be.
    init(
        _ text: String, size: CGFloat, bold: Bool, color: NSColor, anchor: CGPoint,
        align: SketchMark.Align, width: CGFloat, maxLines: Int = 3, middle: Bool = true)
    {
        var size = size
        var rows = Self.rows(text, font: SketchStyle.font(size, bold: bold), width: width)
        while size > 15, rows.count > maxLines || rows.contains(where: {
            Self.measure($0, SketchStyle.font(size, bold: bold)) > width
        }) {
            size *= 0.92
            rows = Self.rows(text, font: SketchStyle.font(size, bold: bold), width: width)
        }
        let font = SketchStyle.font(size, bold: bold)
        ascent = CTFontGetAscent(font)
        descent = CTFontGetDescent(font)
        let height = (ascent + descent) * 1.04
        let total = height * CGFloat(rows.count)
        let top = middle ? anchor.y - total / 2 : anchor.y
        var frame = CGRect.null
        var lines: [Line] = []
        for (index, row) in rows.enumerated() {
            let attributed = NSAttributedString(string: row, attributes: [
                .font: font, NSAttributedString.Key(kCTForegroundColorAttributeName as String): color.cgColor,
            ])
            let line = CTLineCreateWithAttributedString(attributed)
            let rowWidth = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
            let x = switch align {
            case .start: anchor.x
            case .middle: anchor.x - rowWidth / 2
            case .end: anchor.x - rowWidth
            }
            let origin = CGPoint(x: x, y: top + height * CGFloat(index) + ascent)
            lines.append(Line(line: line, origin: origin, width: rowWidth))
            frame = frame.union(CGRect(x: x, y: top + height * CGFloat(index), width: rowWidth, height: height))
        }
        self.lines = lines
        letters = text.count
        self.frame = frame.isNull ? CGRect(origin: anchor, size: .zero) : frame
    }

    /// Draws the first `share` of the text, as if written left to right; returns where the pen is.
    @discardableResult
    func draw(_ share: CGFloat, in context: CGContext) -> CGPoint? {
        let total = lines.reduce(0) { $0 + $1.width }
        var left = total * min(1, share)
        var tip: CGPoint?
        for line in lines where left > 0 {
            let width = min(left, line.width)
            context.saveGState()
            // Letters reach a little past their advance; a finished line is never cut.
            let slack: CGFloat = width < line.width ? 0 : 12
            context.clip(to: CGRect(
                x: line.origin.x - 12, y: line.origin.y - ascent * 1.2,
                width: width + 12 + slack, height: (ascent + descent) * 1.4))
            context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
            context.textPosition = line.origin
            CTLineDraw(line.line, context)
            context.restoreGState()
            tip = CGPoint(x: line.origin.x + width, y: line.origin.y - ascent * 0.35)
            left -= line.width
        }
        return tip
    }

    private static func measure(_ text: String, _ font: CTFont) -> CGFloat {
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: [.font: font]))
        return CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
    }

    private static func rows(_ text: String, font: CTFont, width: CGFloat) -> [String] {
        var rows: [String] = []
        for word in text.split(whereSeparator: \.isWhitespace) {
            if let last = rows.last, measure("\(last) \(word)", font) <= width {
                rows[rows.count - 1] = "\(last) \(word)"
            } else {
                rows.append(String(word))
            }
        }
        return rows
    }
}

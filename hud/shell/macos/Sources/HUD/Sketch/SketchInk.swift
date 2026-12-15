import AppKit

/// A mark as the pen makes it: lines, shading and words, each after the last.
struct SketchInk {
    enum Stroke {
        case line(SketchLine, width: CGFloat, color: NSColor, dashed: Bool)
        /// Fades in over a closed shape.
        case tint(CGPath, NSColor)
        /// Fine strokes inside a closed shape.
        case hatch([SketchLine], clip: CGPath, NSColor)
        /// A dark plate, so words over a line stay readable.
        case plate(CGPath)
        case words(SketchText)
    }

    private struct Step {
        let stroke: Stroke
        let start: Double
        let seconds: Double
    }

    /// How long the pen takes for a line, in board units each second.
    private static let penSpeed: CGFloat = 1500
    private static let lettersPerSecond = 26.0

    private var steps: [Step] = []
    /// How long the mark takes at the pen's own pace.
    private(set) var seconds = 0.0
    /// The line a bright ball goes along once it is drawn.
    private(set) var way: SketchLine?

    init(_ mark: SketchMark, seed: UInt64) {
        var pen = SketchPen(seed: seed)
        let color = SketchStyle.line(mark.tone)
        let words = SketchStyle.text(mark.tone)
        let width: CGFloat = mark.bold ? 5.5 : mark.tone == .quiet ? 2.4 : 3.4
        switch mark.shape {
        case let .block(rect, text, filled):
            let corners = SketchPen.chamfered(rect, cut: 16)
            line(pen.polyline(corners, closed: true), width, color, mark.dashed)
            if filled { shade(.through(corners, closed: true), in: rect, color, &pen) }
            if let text { label(text, in: rect.insetBy(dx: 14, dy: 8), bold: mark.bold, words) }
        case let .orb(rect, text, filled):
            line(pen.ellipse(in: rect, overlap: mark.dashed ? 0 : 0.14), width, color, mark.dashed)
            if filled { shade(CGPath(ellipseIn: rect, transform: nil), in: rect, color, &pen) }
            if let text {
                label(text, in: rect.insetBy(dx: rect.width * 0.12, dy: rect.height * 0.12), bold: mark.bold, words)
            }
        case let .trace(points, curved, closed, filled, arrow, moving):
            let drawn = curved ? pen.curve(points, closed: closed) : pen.polyline(points, closed: closed)
            line(drawn, width, color, mark.dashed)
            if moving { way = SketchLine(drawn) }
            if filled, closed {
                let path = CGPath.through(drawn, closed: true)
                shade(path, in: path.boundingBox, color, &pen)
            }
            if arrow, !closed { arrowhead(drawn, width, color, &pen) }
        case let .link(from, to, bend, text):
            let drawn: [CGPoint]
            if abs(bend) < 1 {
                drawn = pen.straight(from, to)
            } else {
                let length = max(from.distance(to: to), 1)
                let middle = from.moved(to: to, by: 0.5)
                let across = CGPoint(
                    x: middle.x - (to.y - from.y) / length * bend, y: middle.y + (to.x - from.x) / length * bend)
                drawn = pen.curve([from, across, to], closed: false)
            }
            line(drawn, width, color, mark.dashed)
            arrowhead(drawn, width, color, &pen)
            if let text {
                let laid = SketchText(
                    text, size: 26, bold: mark.bold, color: words, anchor: drawn[drawn.count / 2],
                    align: .middle, width: 260, maxLines: 2)
                add(.plate(.through(
                    SketchPen.chamfered(laid.frame.insetBy(dx: -10, dy: -3), cut: 8), closed: true)), 0.08)
                add(.words(laid), Double(text.count) / Self.lettersPerSecond)
            }
        case .note:
            if let laid = mark.laidWords { add(.words(laid), Double(laid.letters) / Self.lettersPerSecond) }
        case let .focus(rect, style):
            let around = rect.insetBy(dx: -14, dy: -14)
            switch style {
            case .brackets:
                for corner in Self.brackets(around) { line(pen.polyline(corner, closed: false), max(width, 4.5), color, false) }
            case .underline:
                let y = rect.maxY + 8
                line(pen.straight(CGPoint(x: rect.minX, y: y), CGPoint(x: rect.maxX, y: y)), max(width, 5), color, false)
            case .shade:
                let corners = SketchPen.chamfered(around, cut: 12)
                add(.tint(.through(corners, closed: true), color.withAlphaComponent(0.2)), 0.5)
                line(pen.polyline(corners, closed: true), 2, color, false)
            }
        case .solid:
            // Its model draws it.
            break
        case let .cells(rect, values):
            line(pen.polyline(SketchPen.chamfered(rect, cut: 12), closed: true), width, color, mark.dashed)
            let each = rect.width / CGFloat(max(values.count, 1))
            for index in values.indices.dropFirst() {
                let x = rect.minX + each * CGFloat(index)
                line(pen.straight(CGPoint(x: x, y: rect.minY), CGPoint(x: x, y: rect.maxY)), 2, color, false)
            }
            for (index, value) in values.enumerated() where !value.isEmpty {
                label(
                    value, in: CGRect(x: rect.minX + each * CGFloat(index), y: rect.minY, width: each, height: rect.height)
                        .insetBy(dx: 5, dy: 4),
                    bold: mark.bold, words)
            }
        }
    }

    /// How hard the pen works at `share` of the mark: full on a line, lighter over shading and words.
    func pressure(_ share: Double) -> Float {
        let time = seconds * share
        guard share > 0, share < 1, let step = steps.last(where: { $0.start <= time }) else { return 0 }
        switch step.stroke {
        case let .line(_, width, _, _): return width > 4 ? 1 : width < 3 ? 0.65 : 0.85
        case .hatch: return 0.7
        case .words: return 0.5
        case .tint, .plate: return 0
        }
    }

    /// Draws the mark's first `share`; returns where the pen is while it is still drawing.
    @discardableResult
    func draw(_ share: Double, in context: CGContext) -> CGPoint? {
        let time = seconds * min(1, share)
        var tip: CGPoint?
        for step in steps where share > 0 && step.start <= time {
            let part = CGFloat(min(1, (time - step.start) / max(step.seconds, 0.001)))
            let at = draw(step.stroke, share >= 1 ? 1 : part, in: context)
            if let at { tip = at }
        }
        return share < 1 ? tip : nil
    }

    private func draw(_ stroke: Stroke, _ share: CGFloat, in context: CGContext) -> CGPoint? {
        switch stroke {
        case let .line(line, width, color, dashed):
            guard let (path, tip) = line.drawn(share) else { return nil }
            context.saveGState()
            context.setLineCap(.round)
            context.setLineJoin(.round)
            if dashed { context.setLineDash(phase: 0, lengths: [width * 3.5, width * 3.5]) }
            // A restrained glow: the same line, wide and faint, under itself.
            for (spread, strength) in [(5.5, 0.035), (4.2, 0.045), (3.0, 0.06), (2.0, 0.1), (1.0, 1.0)] {
                context.setLineWidth(width * spread)
                context.setStrokeColor(color.withAlphaComponent(strength).cgColor)
                context.addPath(path)
                context.strokePath()
            }
            context.restoreGState()
            return tip
        case let .tint(path, color):
            context.addPath(path)
            context.setFillColor(color.withAlphaComponent(color.alphaComponent * share).cgColor)
            context.fillPath()
            return nil
        case let .hatch(lines, clip, color):
            context.saveGState()
            context.addPath(clip)
            context.clip()
            context.setLineWidth(1.6)
            context.setStrokeColor(color.cgColor)
            let reach = share * CGFloat(lines.count)
            for (index, line) in lines.enumerated() {
                if let (path, _) = line.drawn(min(1, reach - CGFloat(index))) { context.addPath(path) }
            }
            context.strokePath()
            context.restoreGState()
            return nil
        case let .plate(path):
            context.addPath(path)
            context.setFillColor(SketchStyle.surface.withAlphaComponent(0.92 * share).cgColor)
            context.fillPath()
            return nil
        case let .words(text):
            return text.draw(share, in: context)
        }
    }

    private mutating func add(_ stroke: Stroke, _ seconds: Double) {
        steps.append(Step(stroke: stroke, start: self.seconds, seconds: seconds))
        self.seconds += seconds
    }

    private mutating func line(_ points: [CGPoint], _ width: CGFloat, _ color: NSColor, _ dashed: Bool) {
        let line = SketchLine(points)
        guard line.length > 0 else { return }
        add(
            .line(line, width: width, color: color, dashed: dashed),
            min(1.1, max(0.08, Double(line.length / Self.penSpeed))))
    }

    private mutating func shade(_ path: CGPath, in rect: CGRect, _ color: NSColor, _ pen: inout SketchPen) {
        add(.tint(path, color.withAlphaComponent(0.09)), 0.12)
        let lines = pen.hatch(in: rect, spacing: 17).map(SketchLine.init)
        add(.hatch(lines, clip: path, color.withAlphaComponent(0.3)), 0.35)
    }

    private mutating func label(_ text: String, in rect: CGRect, bold: Bool, _ color: NSColor) {
        let size = min(38, max(22, rect.height * 0.5))
        let laid = SketchText(
            text, size: size, bold: bold, color: color, anchor: CGPoint(x: rect.midX, y: rect.midY),
            align: .middle, width: max(rect.width, 20), maxLines: max(1, Int(rect.height / 30)))
        add(.words(laid), Double(text.count) / Self.lettersPerSecond)
    }

    private mutating func arrowhead(_ line: [CGPoint], _ width: CGFloat, _ color: NSColor, _ pen: inout SketchPen) {
        guard let tip = line.last, let back = line.last(where: { $0.distance(to: tip) > 14 }) ?? line.first,
              back != tip
        else { return }
        let angle = atan2(tip.y - back.y, tip.x - back.x)
        let reach = 18 + width * 1.6
        let ends = [angle + .pi - 0.46, angle + .pi + 0.46].map {
            CGPoint(x: tip.x + cos($0) * reach, y: tip.y + sin($0) * reach)
        }
        self.line(pen.straight(ends[0], tip) + pen.straight(tip, ends[1]).dropFirst(), width, color, false)
    }

    private static func brackets(_ rect: CGRect) -> [[CGPoint]] {
        let arm = min(44, min(rect.width, rect.height) * 0.34), cut = arm * 0.3
        return [(rect.minX, rect.minY, 1, 1), (rect.maxX, rect.minY, -1, 1),
                (rect.maxX, rect.maxY, -1, -1), (rect.minX, rect.maxY, 1, -1)]
            .map { (x: CGFloat, y: CGFloat, dx: CGFloat, dy: CGFloat) in
                [CGPoint(x: x, y: y + dy * arm), CGPoint(x: x, y: y + dy * cut),
                 CGPoint(x: x + dx * cut, y: y), CGPoint(x: x + dx * arm, y: y)]
            }
    }
}

extension SketchMark {
    /// A note's words where they go on the board.
    var laidWords: SketchText? {
        guard case let .note(anchor, text, size, align) = shape else { return nil }
        let points: CGFloat = switch size {
        case .small: 26
        case .medium: 34
        case .large: 50
        case .huge: 110
        }
        // Words stay on the board, wherever they are anchored.
        let room: CGFloat = switch align {
        case .start: SketchBoard.size.width - anchor.x
        case .middle: 2 * min(anchor.x, SketchBoard.size.width - anchor.x)
        case .end: anchor.x
        }
        return SketchText(
            text, size: points, bold: bold || size == .large || size == .huge, color: SketchStyle.text(tone), anchor: anchor,
            align: align, width: max(120, room))
    }

    var wordsFrame: CGRect? { laidWords?.frame }
}

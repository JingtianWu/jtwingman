import CoreGraphics
import Foundation

/// Places labels beside a model: off everything it covers, off each other, and as near as that
/// allows to what they name.
enum SolidLabels {
    struct Wanted {
        let id: Int
        let size: CGSize
        /// The point on the part the label's line runs to.
        var anchor: CGPoint
        /// How far the label goes up and down with its part.
        var travel: (up: CGFloat, down: CGFloat) = (0, 0)
        /// How much of a straight line from the part to a place runs over other parts, in board
        /// units.
        var over: (CGPoint, CGPoint) -> CGFloat = { _, _ in 0 }
        /// Where the label was, so it stays put unless another place is much better.
        var last: CGPoint?
    }

    /// Clear space around each label.
    static let gap: CGFloat = 12
    static let step: CGFloat = 8

    /// The middle of each label that has a place, in a picture of `size`, tried every `step`.
    static func place(_ labels: [Wanted], around cover: SolidCover, in size: CGSize, step: CGFloat = step) -> [Int: CGPoint] {
        let board = CGRect(origin: .zero, size: size).insetBy(dx: 4, dy: 4)
        // Beside a narrow model labels stand well off it, in columns.
        let sides = cover.sides(in: size)
        let off = (left: min(110, sides.left * 0.22), right: min(110, sides.right * 0.22))
        var placed: [Int: CGPoint] = [:]
        var taken: [(frame: CGRect, from: CGPoint, to: CGPoint)] = []
        // The ones nearest an edge have the fewest places to go.
        let order = labels.sorted { edge($0.anchor, size) < edge($1.anchor, size) }
        for label in order {
            let (w, h) = (label.size.width, label.size.height)
            guard w < board.width, h < board.height else { continue }
            var best: (cost: CGFloat, frame: CGRect)?
            for y in stride(from: board.minY, through: board.maxY - h, by: step) {
                for x in stride(from: board.minX, through: board.maxX - w, by: step) {
                    let frame = CGRect(x: x, y: y, width: w, height: h)
                    var cost = cost(of: frame, label, size)
                    guard cost < best?.cost ?? .infinity else { continue }
                    if frame.maxX < sides.left { cost += abs(sides.left - off.left - frame.maxX) * 0.8 }
                    if frame.minX > size.width - sides.right { cost += abs(frame.minX - (size.width - sides.right + off.right)) * 0.8 }
                    let around = frame.insetBy(dx: -gap, dy: -gap)
                    let passing = travels(around, label)
                    let tip = joint(frame, label.anchor)
                    cost += label.over(label.anchor, tip) * 0.7
                    guard cost < best?.cost ?? .infinity else { continue }
                    guard !taken.contains(where: {
                        $0.frame.intersects(passing) || crosses($0.from, $0.to, label.anchor, tip)
                            || passes(label.anchor, tip, through: $0.frame) || passes($0.from, $0.to, through: around)
                    }), cover.count(in: around) == 0 else { continue }
                    best = (cost, frame)
                }
            }
            guard let frame = best?.frame else { continue }
            placed[label.id] = CGPoint(x: frame.midX, y: frame.midY)
            taken.append((travels(frame, label), label.anchor, joint(frame, label.anchor)))
        }
        return placed
    }

    /// Everywhere a label is as its part moves.
    private static func travels(_ frame: CGRect, _ label: Wanted) -> CGRect {
        CGRect(x: frame.minX, y: frame.minY - label.travel.up, width: frame.width, height: frame.height + label.travel.up + label.travel.down)
    }

    /// Where a label's line meets it: the middle of the side toward the part, or of its near edge.
    static func joint(_ frame: CGRect, _ anchor: CGPoint) -> CGPoint {
        if anchor.x < frame.minX { return CGPoint(x: frame.minX - 8, y: frame.midY) }
        if anchor.x > frame.maxX { return CGPoint(x: frame.maxX + 8, y: frame.midY) }
        let x = min(max(anchor.x, frame.minX + 10), frame.maxX - 10)
        return CGPoint(x: x, y: anchor.y > frame.midY ? frame.maxY + 5 : frame.minY - 5)
    }

    /// How far up and down a placed label can go before it meets the model or the edge.
    static func slide(_ label: CGSize, at middle: CGPoint, around cover: SolidCover, in size: CGSize) -> ClosedRange<CGFloat> {
        func reach(_ way: CGFloat) -> CGFloat {
            var y = middle.y
            while true {
                let next = y + way * step
                let frame = CGRect(x: middle.x - label.width / 2, y: next - label.height / 2, width: label.width, height: label.height)
                guard frame.minY > 4, frame.maxY < size.height - 4, cover.count(in: frame.insetBy(dx: -gap, dy: -gap / 2)) == 0
                else { return y }
                y = next
            }
        }
        return reach(-1)...reach(1)
    }

    private static func edge(_ point: CGPoint, _ size: CGSize) -> CGFloat {
        min(point.x, size.width - point.x, point.y, size.height - point.y)
    }

    private static func cost(of frame: CGRect, _ label: Wanted, _ size: CGSize) -> CGFloat {
        let tip = joint(frame, label.anchor)
        let (dx, dy) = (abs(tip.x - label.anchor.x), abs(tip.y - label.anchor.y))
        // Level lines read best, and a label beside its part better than one above it.
        var cost = hypot(dx, dy) + dy * 0.45 + (label.anchor.x > frame.minX && label.anchor.x < frame.maxX ? 40 : 0)
        if let last = label.last { cost += min(160, hypot(frame.midX - last.x, frame.midY - last.y)) * 0.6 }
        return cost
    }

    static func crosses(_ a: CGPoint, _ b: CGPoint, _ c: CGPoint, _ d: CGPoint) -> Bool {
        func side(_ p: CGPoint, _ q: CGPoint, _ r: CGPoint) -> CGFloat {
            (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x)
        }
        return side(a, b, c) * side(a, b, d) < 0 && side(c, d, a) * side(c, d, b) < 0
    }

    private static func passes(_ from: CGPoint, _ to: CGPoint, through frame: CGRect) -> Bool {
        frame.contains(from) || frame.contains(to)
            || crosses(from, to, frame.origin, CGPoint(x: frame.maxX, y: frame.maxY))
            || crosses(from, to, CGPoint(x: frame.maxX, y: frame.minY), CGPoint(x: frame.minX, y: frame.maxY))
    }
}

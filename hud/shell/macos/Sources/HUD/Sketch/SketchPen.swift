import CoreGraphics
import Foundation

/// A repeatable source of small offsets: the same mark always wobbles the same way.
struct SketchRandom {
    private var state: UInt64

    init(seed: UInt64) { state = seed }

    /// The next value in -1...1 (SplitMix64).
    mutating func next() -> CGFloat {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        z ^= z >> 31
        return CGFloat(Double(z >> 11) / Double(1 << 53)) * 2 - 1
    }
}

/// A line the pen draws, as close points, so any part of it can be drawn.
struct SketchLine: Equatable {
    let points: [CGPoint]
    /// The line's length up to each point.
    let lengths: [CGFloat]

    var length: CGFloat { lengths.last ?? 0 }

    init(_ points: [CGPoint]) {
        self.points = points
        var total: CGFloat = 0
        lengths = points.indices.map { index in
            if index > 0 { total += points[index].distance(to: points[index - 1]) }
            return total
        }
    }

    /// The line's first `share`, and where the pen is then.
    func drawn(_ share: CGFloat) -> (path: CGPath, tip: CGPoint)? {
        guard share > 0, let first = points.first, length > 0 else { return nil }
        let path = CGMutablePath()
        path.move(to: first)
        let end = length * min(1, share)
        var tip = first
        for index in points.indices.dropFirst() {
            if lengths[index] <= end {
                tip = points[index]
                path.addLine(to: tip)
            } else {
                let step = lengths[index] - lengths[index - 1]
                tip = points[index - 1].moved(to: points[index], by: (end - lengths[index - 1]) / step)
                path.addLine(to: tip)
                break
            }
        }
        return (path, tip)
    }
}

extension CGPoint {
    func distance(to other: CGPoint) -> CGFloat { hypot(x - other.x, y - other.y) }

    func moved(to other: CGPoint, by share: CGFloat) -> CGPoint {
        CGPoint(x: x + (other.x - x) * share, y: y + (other.y - y) * share)
    }
}

/// Turns shapes into pen lines: straight and exact at a glance, with a slight drift up close.
struct SketchPen {
    /// How far apart a line's points are, in board units.
    private static let step: CGFloat = 8
    /// The most a line drifts from true, in board units.
    private static let drift: CGFloat = 2.4

    var random: SketchRandom

    init(seed: UInt64) { random = SketchRandom(seed: seed) }

    /// A straight line that bows a little and settles at both ends.
    mutating func straight(_ from: CGPoint, _ to: CGPoint) -> [CGPoint] {
        let length = from.distance(to: to)
        guard length > 0 else { return [from] }
        let across = CGPoint(x: -(to.y - from.y) / length, y: (to.x - from.x) / length)
        let reach = min(Self.drift, length * 0.02)
        let bow = random.next() * reach
        let ripple = random.next() * reach * 0.35
        let count = max(2, Int(length / Self.step))
        return (0...count).map { index in
            let t = CGFloat(index) / CGFloat(count)
            let off = bow * sin(.pi * t) + ripple * sin(.pi * 3 * t)
            let point = from.moved(to: to, by: t)
            return CGPoint(x: point.x + across.x * off, y: point.y + across.y * off)
        }
    }

    mutating func polyline(_ corners: [CGPoint], closed: Bool) -> [CGPoint] {
        guard let first = corners.first else { return [] }
        var points = [first]
        for (from, to) in zip(corners, corners.dropFirst()) {
            points += straight(from, to).dropFirst()
        }
        if closed, let last = corners.last, last != first {
            points += straight(last, first).dropFirst()
        }
        return points
    }

    /// A smooth line through the points.
    mutating func curve(_ through: [CGPoint], closed: Bool) -> [CGPoint] {
        guard through.count > 2 else { return polyline(through, closed: closed) }
        let count = through.count
        func at(_ index: Int) -> CGPoint {
            closed ? through[(index + count) % count] : through[min(max(index, 0), count - 1)]
        }
        let wave = random.next() * Self.drift * 0.5
        var points = [through[0]]
        for segment in 0..<(closed ? count : count - 1) {
            let (a, b, c, d) = (at(segment - 1), at(segment), at(segment + 1), at(segment + 2))
            let pieces = max(3, Int(b.distance(to: c) / Self.step))
            for piece in 1...pieces {
                let t = CGFloat(piece) / CGFloat(pieces)
                func blend(_ a: CGFloat, _ b: CGFloat, _ c: CGFloat, _ d: CGFloat) -> CGFloat {
                    let slopeB = (c - a) / 2, slopeC = (d - b) / 2
                    let t2 = t * t, t3 = t2 * t
                    return (2 * t3 - 3 * t2 + 1) * b + (t3 - 2 * t2 + t) * slopeB
                        + (3 * t2 - 2 * t3) * c + (t3 - t2) * slopeC
                }
                let off = wave * sin(.pi * t)
                points.append(CGPoint(x: blend(a.x, b.x, c.x, d.x), y: blend(a.y, b.y, c.y, d.y) + off))
            }
        }
        return points
    }

    /// An ellipse drawn once round and `overlap` radians past its start.
    mutating func ellipse(in rect: CGRect, overlap: CGFloat) -> [CGPoint] {
        let radius = (rect.width + rect.height) / 4
        let start = -.pi / 2 + random.next() * 0.5
        let sweep = 2 * CGFloat.pi + overlap
        let drift = random.next() * min(0.012, Self.drift / max(radius, 1))
        let count = max(24, Int(radius * 2 * .pi / Self.step))
        return (0...count).map { index in
            let t = CGFloat(index) / CGFloat(count)
            let angle = start + sweep * t
            let reach = 1 + drift * sin(angle * 2) + drift * t
            return CGPoint(
                x: rect.midX + cos(angle) * rect.width / 2 * reach,
                y: rect.midY + sin(angle) * rect.height / 2 * reach)
        }
    }

    /// Parallel strokes at 45 degrees across a closed outline's box; the caller clips them.
    mutating func hatch(in rect: CGRect, spacing: CGFloat) -> [[CGPoint]] {
        stride(from: rect.minX - rect.height + spacing, to: rect.maxX, by: spacing).map { x in
            let jitter = random.next() * spacing * 0.12
            return [CGPoint(x: x + jitter, y: rect.maxY), CGPoint(x: x + rect.height + jitter, y: rect.minY)]
        }
    }

    /// A rectangle with its corners cut at an angle, JT's panel shape.
    static func chamfered(_ rect: CGRect, cut: CGFloat) -> [CGPoint] {
        let cut = min(cut, min(rect.width, rect.height) / 3)
        return [
            CGPoint(x: rect.minX + cut, y: rect.minY), CGPoint(x: rect.maxX - cut, y: rect.minY),
            CGPoint(x: rect.maxX, y: rect.minY + cut), CGPoint(x: rect.maxX, y: rect.maxY - cut),
            CGPoint(x: rect.maxX - cut, y: rect.maxY), CGPoint(x: rect.minX + cut, y: rect.maxY),
            CGPoint(x: rect.minX, y: rect.maxY - cut), CGPoint(x: rect.minX, y: rect.minY + cut),
        ]
    }
}

extension CGPath {
    static func through(_ points: [CGPoint], closed: Bool = false) -> CGPath {
        let path = CGMutablePath()
        path.addLines(between: points)
        if closed { path.closeSubpath() }
        return path
    }
}

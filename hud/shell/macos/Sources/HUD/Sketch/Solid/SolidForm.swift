import Foundation
import simd

/// Each kind of solid as a mesh, centred on the part's own origin.
extension SolidPart {
    /// Parts without a surface of their own: groups, and areas painted on another part.
    var isDrawn: Bool {
        switch form {
        case .group, .patch: false
        default: true
        }
    }

    /// A straight pipe or arrow whose ends follow other parts, or stay at points of its group.
    var ends: (from: SolidEnd, to: SolidEnd, thick: Float)? {
        switch form {
        case let .rod(from, to, thick), let .arrow(from, to, thick): (from, to, thick)
        default: nil
        }
    }

    /// The part's surface with `cut` degrees taken out on the side that `viewer` points to, both
    /// in the part's frame. Rods and arrows have none: their ends place ready-made ones.
    func mesh(cut: Float = 0, viewer: SIMD3<Float> = SIMD3(0, 0, 1)) -> SolidMesh {
        let stand = axis.stand
        let toViewer = stand.inverse.act(viewer)
        let wedge = cut > 0.5 ? SolidMesh.Cut(facing: atan2(toViewer.x, toViewer.z), angle: cut * .pi / 180) : nil
        func round(_ size: SIMD3<Float>, _ profile: [SIMD2<Float>], loop: Bool = false) -> SolidMesh {
            SolidMesh.turned(profile, loop: loop, cut: wedge).scaled(axis.own(size)).turned(by: stand)
        }
        switch form {
        case .group, .patch, .rod, .arrow:
            return SolidMesh()
        case let .box(size, hollow):
            guard cut > 0.5 else { return SolidMesh.box(size, wall: 0, side: SIMD3(0, 0, 1), open: 0) }
            let hollow = hollow > 0 ? hollow : 0.9
            let wide = simd_abs(viewer)
            let side: SIMD3<Float> = wide.y > max(wide.x, wide.z) ? SIMD3(0, viewer.y > 0 ? 1 : -1, 0)
                : wide.x > wide.z ? SIMD3(viewer.x > 0 ? 1 : -1, 0, 0) : SIMD3(0, 0, viewer.z > 0 ? 1 : -1)
            return SolidMesh.box(size, wall: size.min() * (1 - hollow) / 2, side: side, open: min(1, cut / 90))
        case let .ball(size, hollow):
            let outer = Self.arc(around: 0, radius: 1, from: -.pi / 2, to: .pi / 2, steps: 28)
            var mesh = SolidMesh.turned(Self.shell(outer, hollow), loop: false, cut: wedge)
            for index in mesh.positions.indices {
                let at = mesh.positions[index]
                mesh.uvs[index].y = 0.5 - asin(min(1, max(-1, at.y / max(length(at), 1e-6)))) / .pi
            }
            return mesh.scaled(axis.own(size) / 2).turned(by: stand)
        case let .cylinder(size, hollow):
            return round(size, Self.shell([SIMD2(0, -0.5), SIMD2(0.5, -0.5), SIMD2(0.5, 0.5), SIMD2(0, 0.5)], hollow))
        case let .cone(size, top, hollow):
            return round(size, Self.shell([SIMD2(0, -0.5), SIMD2(0.5, -0.5), SIMD2(0.5 * top, 0.5), SIMD2(0, 0.5)], hollow))
        case let .tube(size, hollow):
            let inner = 0.5 * hollow
            return round(size, [SIMD2(inner, -0.5), SIMD2(0.5, -0.5), SIMD2(0.5, 0.5), SIMD2(inner, 0.5)], loop: true)
        case let .ring(size):
            let own = axis.own(size)
            let wide = max(own.x, own.z) / 2, band = min(own.y / 2, wide * 0.48)
            let profile = (0..<20).map { index -> SIMD2<Float> in
                let angle = 2 * Float.pi * Float(index) / 20
                return SIMD2(wide - band + band * cos(angle), band * sin(angle))
            }
            return SolidMesh.turned(profile, loop: true, cut: wedge)
                .scaled(SIMD3(own.x / 2 / wide, 1, own.z / 2 / wide)).turned(by: stand)
        case let .capsule(size, hollow):
            let own = axis.own(size)
            let radius = min(own.x, own.y) / 2, straight = own.y / 2 - radius
            let profile = Self.arc(around: -straight, radius: radius, from: -.pi / 2, to: 0, steps: 12)
                + Self.arc(around: straight, radius: radius, from: 0, to: .pi / 2, steps: 12)
            return SolidMesh.turned(Self.shell(profile, hollow), loop: false, cut: wedge)
                .scaled(SIMD3(own.x / 2 / radius, 1, own.z / 2 / radius)).turned(by: stand)
        case let .pipe(points, thick, curved, closed):
            let line = curved
                ? SolidOutline.smooth(points, closed: closed, steps: max(2, min(12, 120 / points.count)))
                : SolidOutline.rounded(points, by: thick * 0.9, closed: closed)
            return SolidMesh.pipe(line, thick: thick, closed: closed)
        case let .plate(outline, thick, curved):
            let line = curved ? SolidOutline.smooth(outline, closed: true, steps: max(2, min(8, 96 / outline.count))) : outline
            switch axis {
            case .x, .minusX:
                return SolidMesh.plate(line.map { SIMD2(-$0.x, $0.y) }, thick: thick)
                    .turned(by: simd_quatf(angle: .pi / 2, axis: SIMD3(0, 1, 0)))
            case .y, .minusY:
                return SolidMesh.plate(line.map { SIMD2($0.x, -$0.y) }, thick: thick)
                    .turned(by: simd_quatf(angle: -.pi / 2, axis: SIMD3(1, 0, 0)))
            case .z, .minusZ:
                return SolidMesh.plate(line, thick: thick)
            }
        case let .turned(given, curved, hollow):
            return Self.turned(given, curved: curved, hollow: hollow, cut: wedge).turned(by: stand)
        }
    }

    /// A profile that meets the axis at both ends is solid, or a shell with `hollow`. One that
    /// stays off it is a thin wall, open at that end.
    private static func turned(_ given: [SIMD2<Float>], curved: Bool, hollow: Float, cut: SolidMesh.Cut?) -> SolidMesh {
        var line = curved ? SolidOutline.smooth(given, closed: false, steps: max(2, min(8, 90 / max(given.count, 1)))) : given
        line = line.map { SIMD2(max(0, $0.x), $0.y) }
        guard let first = line.first, let last = line.last else { return SolidMesh() }
        if SolidOutline.area(line + [SIMD2(0, last.y), SIMD2(0, first.y)]) < 0 { line.reverse() }
        let wide = line.map(\.x).max() ?? 0
        if first.x < wide * 0.01, last.x < wide * 0.01 {
            return SolidMesh.turned(shell(line, hollow), loop: false, cut: cut)
        }
        let wall = wide * 0.06
        let inner = line.indices.map { index -> SIMD2<Float> in
            let way = line[min(index + 1, line.count - 1)] - line[max(index - 1, 0)]
            let out = length_squared(way) > 0 ? normalize(SIMD2(way.y, -way.x)) : SIMD2(1, 0)
            let at = line[index] - out * wall
            return SIMD2(line[index].x < wide * 0.01 ? 0 : max(0, at.x), at.y)
        }
        return SolidMesh.turned(line + inner.reversed(), loop: true, cut: cut)
    }

    private static func arc(around y: Float, radius: Float, from: Float, to: Float, steps: Int) -> [SIMD2<Float>] {
        (0...steps).map { step in
            let angle = from + (to - from) * Float(step) / Float(steps)
            // Exactly on the axis at the poles, so no pinhole is left.
            let wide = abs(abs(angle) - .pi / 2) < 1e-4 ? 0 : radius * cos(angle)
            return SIMD2(wide, y + radius * sin(angle))
        }
    }

    /// The profile with its inside taken out, leaving a wall.
    private static func shell(_ profile: [SIMD2<Float>], _ hollow: Float) -> [SIMD2<Float>] {
        guard hollow > 0, let low = profile.map(\.y).min(), let high = profile.map(\.y).max() else { return profile }
        let middle = SIMD2(0, (low + high) / 2)
        return profile + profile.reversed().map { middle + ($0 - middle) * hollow }
    }
}

extension SolidAxis {
    /// The rotation that stands an upright solid along this axis.
    var stand: simd_quatf {
        switch self {
        case .y: simd_quatf(ix: 0, iy: 0, iz: 0, r: 1)
        case .minusY: simd_quatf(angle: .pi, axis: SIMD3(1, 0, 0))
        case .x: simd_quatf(angle: -.pi / 2, axis: SIMD3(0, 0, 1))
        case .minusX: simd_quatf(angle: .pi / 2, axis: SIMD3(0, 0, 1))
        case .z: simd_quatf(angle: .pi / 2, axis: SIMD3(1, 0, 0))
        case .minusZ: simd_quatf(angle: -.pi / 2, axis: SIMD3(1, 0, 0))
        }
    }

    /// A size as it stands in the model, in the upright solid's own frame.
    func own(_ size: SIMD3<Float>) -> SIMD3<Float> {
        switch self {
        case .y, .minusY: size
        case .x, .minusX: SIMD3(size.y, size.x, size.z)
        case .z, .minusZ: SIMD3(size.x, size.z, size.y)
        }
    }
}

extension SolidOutline {
    /// Straight stretches with their corners rounded.
    static func rounded(_ points: [SIMD3<Float>], by radius: Float, closed: Bool) -> [SIMD3<Float>] {
        guard points.count > 2 else { return points }
        let count = points.count
        return points.indices.flatMap { index -> [SIMD3<Float>] in
            let corner = points[index]
            guard closed || (index > 0 && index < count - 1) else { return [corner] }
            let (back, on) = (points[(index + count - 1) % count] - corner, points[(index + 1) % count] - corner)
            let (a, b) = (length(back), length(on))
            guard a > 0, b > 0 else { return [] }
            let start = corner + back / a * min(radius, a * 0.45), end = corner + on / b * min(radius, b * 0.45)
            return (0...5).map { step in
                let t = Float(step) / 5
                let (one, two): (SIMD3<Float>, SIMD3<Float>) = (start + (corner - start) * t, corner + (end - corner) * t)
                return one + (two - one) * t
            }
        }
    }
}

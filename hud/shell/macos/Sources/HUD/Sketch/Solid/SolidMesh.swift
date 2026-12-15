import Foundation
import simd

/// A part's surface, its cut faces and the lines along its edges, in the part's own frame.
struct SolidMesh {
    /// A wedge taken out of a solid around its axis, `facing` radians from its front.
    struct Cut: Equatable {
        var facing: Float = 0
        /// How much is out, in radians.
        var angle: Float
    }

    var positions: [SIMD3<Float>] = []
    var normals: [SIMD3<Float>] = []
    var uvs: [SIMD2<Float>] = []
    var triangles: [UInt32] = []
    /// The faces a cut lays open, apart so they can look cut.
    var sections: [UInt32] = []
    var edges: [[SIMD3<Float>]] = []

    private static let smoothest: Float = 0.82

    var low: SIMD3<Float> { positions.reduce(SIMD3(repeating: .infinity), simd_min) }
    var high: SIMD3<Float> { positions.reduce(SIMD3(repeating: -.infinity), simd_max) }

    /// The outermost points, enough to know how far the part reaches in any direction.
    var reach: [SIMD3<Float>] {
        var found: [SIMD3<Float>] = []
        for x in -1...1 {
            for y in -1...1 {
                for z in -1...1 where (x, y, z) != (0, 0, 0) {
                    let way = SIMD3(Float(x), Float(y), Float(z))
                    if let far = positions.max(by: { dot($0, way) < dot($1, way) }), !found.contains(far) { found.append(far) }
                }
            }
        }
        return found
    }

    // MARK: Building

    private mutating func vertex(_ at: SIMD3<Float>, _ normal: SIMD3<Float>, _ uv: SIMD2<Float> = .zero) -> UInt32 {
        positions.append(at)
        normals.append(normal)
        uvs.append(uv)
        return UInt32(positions.count - 1)
    }

    /// Adds a triangle facing the way its corners' normals do.
    private mutating func triangle(_ a: UInt32, _ b: UInt32, _ c: UInt32, section: Bool = false) {
        let (p, q, r) = (positions[Int(a)], positions[Int(b)], positions[Int(c)])
        let face = cross(q - p, r - p)
        guard length_squared(face) > 1e-14 else { return }
        let out = normals[Int(a)] + normals[Int(b)] + normals[Int(c)]
        let corners = dot(face, out) >= 0 ? [a, b, c] : [a, c, b]
        if section { sections += corners } else { triangles += corners }
    }

    private mutating func quad(_ a: SIMD3<Float>, _ b: SIMD3<Float>, _ c: SIMD3<Float>, _ d: SIMD3<Float>, _ normal: SIMD3<Float>, section: Bool = false) {
        let corners = [a, b, c, d].map { vertex($0, normal) }
        triangle(corners[0], corners[1], corners[2], section: section)
        triangle(corners[0], corners[2], corners[3], section: section)
    }

    /// A profile of (radius, height) points turned around the upright axis. The profile runs with
    /// the solid on its left; `loop` joins its end to its start instead of closing at the axis.
    static func turned(_ profile: [SIMD2<Float>], loop: Bool, cut: Cut?, segments: Int = 56) -> SolidMesh {
        var mesh = SolidMesh()
        var points = profile
        if loop, let first = points.first { points.append(first) }
        guard points.count > 1 else { return mesh }
        let gap = min(max(cut?.angle ?? 0, 0), 5.8)
        let isCut = gap > 0.02
        let start = (cut?.facing ?? 0) + gap / 2
        let sweep = 2 * Float.pi - (isCut ? gap : 0)
        let steps = max(8, Int((Float(segments) * sweep / (2 * .pi)).rounded()))
        let angles = (0...steps).map { start + sweep * Float($0) / Float(steps) }
        func place(_ p: SIMD2<Float>, _ a: Float) -> SIMD3<Float> { SIMD3(p.x * sin(a), p.y, p.x * cos(a)) }
        let flat = zip(points, points.dropFirst()).map { a, b -> SIMD2<Float> in
            let way = b - a
            let size = length(way)
            return size > 0 ? SIMD2(way.y, -way.x) / size : .zero
        }
        func joined(_ one: Int, _ other: Int) -> SIMD2<Float> {
            guard flat.indices.contains(other), dot(flat[one], flat[other]) > smoothest else { return flat[one] }
            return normalize(flat[one] + flat[other])
        }
        let last = flat.count - 1
        for index in flat.indices where flat[index] != .zero {
            let (from, to) = (points[index], points[index + 1])
            let before = joined(index, index > 0 ? index - 1 : loop ? last : -1)
            let after = joined(index, index < last ? index + 1 : loop ? 0 : -1)
            let base = UInt32(mesh.positions.count)
            for angle in angles {
                for (point, normal) in [(from, before), (to, after)] {
                    _ = mesh.vertex(
                        place(point, angle), SIMD3(normal.x * sin(angle), normal.y, normal.x * cos(angle)),
                        SIMD2(angle / (2 * .pi) + 0.5, point.y))
                }
            }
            for step in 0..<UInt32(steps) {
                let corner = base + step * 2
                mesh.triangle(corner, corner + 1, corner + 3)
                mesh.triangle(corner, corner + 3, corner + 2)
            }
        }
        // A line around each corner of the profile.
        for index in points.indices.dropLast(loop ? 1 : 0) where points[index].x > 1e-4 {
            let previous = index > 0 ? index - 1 : loop ? last : nil
            let next = index <= last ? index : nil
            let sharp = if let previous, let next { dot(flat[previous], flat[next]) < smoothest } else { true }
            if sharp { mesh.edges.append(angles.map { place(points[index], $0) }) }
        }
        if isCut {
            let outline = loop ? Array(points.dropLast()) : points
            for (angle, side) in [(start, Float(-1)), (start + sweep, Float(1))] {
                let normal = SIMD3(cos(angle) * side, 0, -sin(angle) * side)
                let corners = outline.map { mesh.vertex(place($0, angle), normal) }
                for (a, b, c) in SolidOutline.triangles(outline) {
                    mesh.triangle(corners[a], corners[b], corners[c], section: true)
                }
                mesh.edges.append((outline + [outline[0]]).map { place($0, angle) })
            }
        }
        return mesh
    }

    /// A box, or with `open` a hollow one whose front side is drawn down by that much.
    static func box(_ size: SIMD3<Float>, wall: Float, side: SIMD3<Float>, open: Float) -> SolidMesh {
        var mesh = SolidMesh()
        let half = size / 2
        let ways: [SIMD3<Float>] = [.init(1, 0, 0), .init(-1, 0, 0), .init(0, 1, 0), .init(0, -1, 0), .init(0, 0, 1), .init(0, 0, -1)]
        func across(_ way: SIMD3<Float>) -> (SIMD3<Float>, SIMD3<Float>) {
            let up: SIMD3<Float> = abs(way.y) > 0.5 ? SIMD3(0, 0, 1) : SIMD3(0, 1, 0)
            return (cross(up, way), up)
        }
        func face(_ way: SIMD3<Float>, _ half: SIMD3<Float>, inward: Bool, height: Float = 1) {
            let (right, up) = across(way)
            let (o, r, u) = (way * half, right * half, up * half)
            let top = u * (2 * height - 1)
            mesh.quad(o - r - u, o + r - u, o + r + top, o - r + top, inward ? -way : way)
        }
        for way in ways { face(way, half, inward: false, height: way == side ? 1 - open : 1) }
        if open > 0 {
            let inner = half - SIMD3(repeating: wall)
            for way in ways where way != side { face(way, inner, inward: true) }
            let (right, up) = across(side)
            let (o, r, u) = (side * half, right * half, up * half)
            let (p, q, v) = (side * half, right * inner, up * inner)
            for (a, b, c, d) in [
                (o - r - u, o - r + u, p - q + v, p - q - v), (o + r - u, o + r + u, p + q + v, p + q - v),
                (o - r + u, o + r + u, p + q + v, p - q + v), (o - r - u, o + r - u, p + q - v, p - q - v),
            ] { mesh.quad(a, b, c, d, side, section: true) }
            // The walls between the opening's rim and the room inside.
            let back = side * (inner - half)
            for (a, b, way) in [(p - q - v, p - q + v, right), (p + q - v, p + q + v, -right), (p - q + v, p + q + v, -up), (p - q - v, p + q - v, up)] {
                mesh.quad(a, b, b + back, a + back, way)
            }
            mesh.edges.append([p - q - v, p + q - v, p + q + v, p - q + v, p - q - v])
        }
        for z in [half.z, -half.z] {
            mesh.edges.append([
                SIMD3(-half.x, -half.y, z), SIMD3(half.x, -half.y, z), SIMD3(half.x, half.y, z), SIMD3(-half.x, half.y, z),
                SIMD3(-half.x, -half.y, z),
            ])
        }
        for (x, y) in [(half.x, half.y), (-half.x, half.y), (-half.x, -half.y), (half.x, -half.y)] {
            mesh.edges.append([SIMD3(x, y, half.z), SIMD3(x, y, -half.z)])
        }
        return mesh
    }

    /// An outline in the x-y plane given thickness along z.
    static func plate(_ outline: [SIMD2<Float>], thick: Float) -> SolidMesh {
        var mesh = SolidMesh()
        let outline = SolidOutline.area(outline) < 0 ? outline.reversed() : outline
        let faces = SolidOutline.triangles(outline)
        for z in [thick / 2, -thick / 2] {
            let normal = SIMD3<Float>(0, 0, z > 0 ? 1 : -1)
            let corners = outline.map { mesh.vertex(SIMD3($0.x, $0.y, z), normal) }
            for (a, b, c) in faces { mesh.triangle(corners[a], corners[b], corners[c]) }
            mesh.edges.append((outline + [outline[0]]).map { SIMD3($0.x, $0.y, z) })
        }
        let count = outline.count
        let flat = (0..<count).map { index -> SIMD2<Float> in
            let way = outline[(index + 1) % count] - outline[index]
            return normalize(SIMD2(way.y, -way.x))
        }
        for index in 0..<count {
            func joined(_ other: Int) -> SIMD3<Float> {
                let both = dot(flat[index], flat[other]) > smoothest ? normalize(flat[index] + flat[other]) : flat[index]
                return SIMD3(both.x, both.y, 0)
            }
            let (a, b) = (outline[index], outline[(index + 1) % count])
            let (before, after) = (joined((index + count - 1) % count), joined((index + 1) % count))
            let corners = [
                mesh.vertex(SIMD3(a.x, a.y, thick / 2), before), mesh.vertex(SIMD3(a.x, a.y, -thick / 2), before),
                mesh.vertex(SIMD3(b.x, b.y, -thick / 2), after), mesh.vertex(SIMD3(b.x, b.y, thick / 2), after),
            ]
            mesh.triangle(corners[0], corners[1], corners[2])
            mesh.triangle(corners[0], corners[2], corners[3])
            if dot(flat[index], flat[(index + count - 1) % count]) < smoothest {
                mesh.edges.append([SIMD3(a.x, a.y, thick / 2), SIMD3(a.x, a.y, -thick / 2)])
            }
        }
        return mesh
    }

    /// A round pipe along points, with rounded ends.
    static func pipe(_ path: [SIMD3<Float>], thick: Float, closed: Bool, sides: Int = 14) -> SolidMesh {
        var mesh = SolidMesh()
        let radius = thick / 2
        let line = closed ? path + [path[0]] : path
        guard line.count > 1 else { return mesh }
        func along(_ index: Int) -> SIMD3<Float> {
            let count = line.count
            let before = index > 0 ? line[index - 1] : closed ? line[count - 2] : line[0]
            let after = index < count - 1 ? line[index + 1] : closed ? line[1] : line[count - 1]
            let way = after - before
            return length_squared(way) > 0 ? normalize(way) : SIMD3(0, 1, 0)
        }
        var rings: [(SIMD3<Float>, SIMD3<Float>, SIMD3<Float>, Float, Float)] = []
        var way = along(0)
        var right = normalize(cross(way, abs(way.y) < 0.9 ? SIMD3(0, 1, 0) : SIMD3(1, 0, 0)))
        for index in line.indices {
            let next = along(index)
            right = simd_quatf(from: way, to: next).act(right)
            way = next
            right = normalize(right - way * dot(right, way))
            rings.append((line[index], right, cross(way, right), radius, 0))
        }
        if !closed {
            // Rounded ends: rings that close in, with normals turning to the end.
            func cap(_ ring: (SIMD3<Float>, SIMD3<Float>, SIMD3<Float>, Float, Float), _ side: Float, _ way: SIMD3<Float>) -> [(SIMD3<Float>, SIMD3<Float>, SIMD3<Float>, Float, Float)] {
                [0.5, 1.0, 1.5].map { angle in
                    (ring.0 + way * side * radius * sin(Float(angle)), ring.1, ring.2, radius * cos(Float(angle)), side * Float(angle))
                }
            }
            rings = cap(rings[0], -1, along(0)).reversed() + rings + cap(rings[rings.count - 1], 1, along(line.count - 1))
        }
        for ring in rings {
            let forward = cross(ring.1, ring.2)
            for step in 0...sides {
                let angle = 2 * .pi * Float(step) / Float(sides)
                let out = ring.1 * cos(angle) + ring.2 * sin(angle)
                _ = mesh.vertex(ring.0 + out * ring.3, normalize(out * cos(ring.4) + forward * sin(ring.4)))
            }
        }
        let width = UInt32(sides + 1)
        for ring in 0..<UInt32(rings.count - 1) {
            for step in 0..<UInt32(sides) {
                let corner = ring * width + step
                mesh.triangle(corner, corner + 1, corner + width + 1)
                mesh.triangle(corner, corner + width + 1, corner + width)
            }
        }
        return mesh
    }

    /// How far along a ray the surface is first met, in lengths of `way`.
    func hit(from start: SIMD3<Float>, toward way: SIMD3<Float>) -> Float? {
        var nearest: Float?
        for list in [triangles, sections] {
            for index in stride(from: 0, to: list.count - 2, by: 3) {
                let a = positions[Int(list[index])]
                let (one, two) = (positions[Int(list[index + 1])] - a, positions[Int(list[index + 2])] - a)
                let across = cross(way, two), area = dot(one, across)
                guard abs(area) > 1e-12 else { continue }
                let out = start - a, u = dot(out, across) / area
                guard u >= 0, u <= 1 else { continue }
                let around = cross(out, one), v = dot(way, around) / area
                guard v >= 0, u + v <= 1 else { continue }
                let far = dot(two, around) / area
                if far > 0, far < nearest ?? .infinity { nearest = far }
            }
        }
        return nearest
    }

    // MARK: Placing

    func mapped(_ point: (SIMD3<Float>) -> SIMD3<Float>, normal: (SIMD3<Float>) -> SIMD3<Float>) -> SolidMesh {
        var mesh = self
        mesh.positions = positions.map(point)
        mesh.normals = normals.map { normalize(normal($0)) }
        mesh.edges = edges.map { $0.map(point) }
        return mesh
    }

    func scaled(_ scale: SIMD3<Float>) -> SolidMesh {
        mapped({ $0 * scale }, normal: { $0 / scale })
    }

    func turned(by turn: simd_quatf) -> SolidMesh {
        mapped(turn.act, normal: turn.act)
    }
}

/// Flat outlines: smoothing them and filling them with triangles.
enum SolidOutline {
    static func area(_ points: [SIMD2<Float>]) -> Float {
        points.indices.reduce(0) { sum, index in
            let (a, b) = (points[index], points[(index + 1) % points.count])
            return sum + (a.x * b.y - b.x * a.y) / 2
        }
    }

    /// Cuts off one corner at a time. An outline that crosses itself is filled as far as it goes.
    static func triangles(_ points: [SIMD2<Float>]) -> [(Int, Int, Int)] {
        var left = Array(points.indices)
        if area(points) < 0 { left.reverse() }
        func turn(_ a: Int, _ b: Int, _ c: Int) -> Float {
            let (p, q) = (points[b] - points[a], points[c] - points[b])
            return p.x * q.y - p.y * q.x
        }
        var found: [(Int, Int, Int)] = []
        while left.count > 3 {
            let count = left.count
            let ear = (0..<count).first { index in
                let (a, b, c) = (left[(index + count - 1) % count], left[index], left[(index + 1) % count])
                guard turn(a, b, c) > 0 else { return false }
                return !left.contains { other in
                    guard other != a, other != b, other != c, points[other] != points[a], points[other] != points[b], points[other] != points[c]
                    else { return false }
                    return turn(a, b, other) >= 0 && turn(b, c, other) >= 0 && turn(c, a, other) >= 0
                }
            }
            // Corners in line are not ears, and take nothing with them.
            let index = ear ?? (0..<count).min { one, other in
                func size(_ index: Int) -> Float {
                    abs(turn(left[(index + count - 1) % count], left[index], left[(index + 1) % count]))
                }
                return size(one) < size(other)
            }!
            if ear != nil { found.append((left[(index + count - 1) % count], left[index], left[(index + 1) % count])) }
            left.remove(at: index)
        }
        if left.count == 3 { found.append((left[0], left[1], left[2])) }
        return found
    }

    /// A smooth line through the points, each stretch in `steps` pieces.
    static func smooth<V: SIMD>(_ points: [V], closed: Bool, steps: Int) -> [V] where V.Scalar == Float {
        guard points.count > 2 else { return points }
        let count = points.count
        func point(_ index: Int) -> V { closed ? points[(index + count) % count] : points[min(max(index, 0), count - 1)] }
        var line: [V] = []
        for index in 0..<(closed ? count : count - 1) {
            let (a, b, c, d) = (point(index - 1), point(index), point(index + 1), point(index + 2))
            for step in 0..<steps {
                let t = Float(step) / Float(steps)
                let one: V = (c - a) * t
                let two: V = (a * 2 - b * 5 + c * 4 - d) * (t * t)
                let three: V = (b * 3 - a - c * 3 + d) * (t * t * t)
                line.append((b * 2 + one + two + three) * 0.5)
            }
        }
        if !closed { line.append(points[count - 1]) }
        return line
    }
}

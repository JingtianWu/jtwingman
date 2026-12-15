import CoreGraphics
import Foundation
import simd

/// Where a model is seen from. Places on the picture are in board units, from its top left.
struct SolidCamera: Equatable {
    /// Half the height of view, as a slope: a long lens, so shapes keep their proportions.
    static let slope: Float = tan(13 * .pi / 180)

    var center = SIMD3<Float>()
    var turn: Float
    var tilt: Float
    var distance: Float = 10

    /// From the model toward the viewer.
    var toViewer: SIMD3<Float> {
        let (t, p) = (turn * .pi / 180, tilt * .pi / 180)
        return SIMD3(sin(t) * cos(p), sin(p), cos(t) * cos(p))
    }

    var right: SIMD3<Float> { SIMD3(cos(turn * .pi / 180), 0, -sin(turn * .pi / 180)) }
    var up: SIMD3<Float> { cross(toViewer, right) }
    var position: SIMD3<Float> { center + toViewer * distance }

    /// The camera's place and direction in the model's frame.
    var matrix: simd_float4x4 {
        simd_float4x4(columns: (SIMD4(right, 0), SIMD4(up, 0), SIMD4(toViewer, 0), SIMD4(position, 1)))
    }

    /// Where a point falls on a picture of `size`, and how far in front of the camera it is.
    func project(_ point: SIMD3<Float>, _ size: CGSize) -> SIMD3<Float> {
        let way = point - position
        let depth = max(-dot(way, toViewer), 1e-3)
        let unit = Float(size.height) / 2 / (depth * Self.slope)
        return SIMD3(Float(size.width) / 2 + dot(way, right) * unit, Float(size.height) / 2 - dot(way, up) * unit, depth)
    }

    func point(_ place: SIMD3<Float>, _ size: CGSize) -> SIMD3<Float> {
        let unit = Float(size.height) / 2 / (place.z * Self.slope)
        return position - toViewer * place.z + right * ((place.x - Float(size.width) / 2) / unit)
            + up * ((Float(size.height) / 2 - place.y) / unit)
    }

    func toward(_ other: SolidCamera, _ share: Float) -> SolidCamera {
        if share <= 0 { return self }
        if share >= 1 { return other }
        let around = remainder(other.turn - turn, 360)
        return SolidCamera(
            center: center + (other.center - center) * share, turn: turn + around * share,
            tilt: tilt + (other.tilt - tilt) * share, distance: distance * pow(other.distance / distance, share))
    }

    /// Sees every point, inside `room` of the picture's width and height.
    static func fitting(_ points: [SIMD3<Float>], _ view: SolidView, aspect: Float, room: SIMD2<Float>) -> SolidCamera {
        var camera = SolidCamera(turn: view.turn, tilt: view.tilt)
        guard !points.isEmpty else { return camera }
        let low = points.reduce(SIMD3(repeating: Float.infinity), simd_min)
        let high = points.reduce(SIMD3(repeating: -Float.infinity), simd_max)
        camera.center = (low + high) / 2
        let (right, up, front) = (camera.right, camera.up, camera.toViewer)
        let wide = slope * aspect * room.x, tall = slope * room.y
        for _ in 0..<5 {
            let places = points.map { point -> SIMD3<Float> in
                let way = point - camera.center
                return SIMD3(dot(way, right), dot(way, up), dot(way, front))
            }
            camera.distance = max(1e-3, places.map { $0.z + max(abs($0.x) / wide, abs($0.y) / tall) }.max() ?? 1)
            // Its middle on the picture, not in space, belongs in the middle.
            let seen = places.map { SIMD2($0.x, $0.y) / max(camera.distance - $0.z, 1e-3) }
            let middle = (seen.reduce(SIMD2(repeating: .infinity), simd_min) + seen.reduce(SIMD2(repeating: -.infinity), simd_max)) / 2
            camera.center += (right * middle.x + up * middle.y) * camera.distance
        }
        camera.distance /= max(view.zoom, 0.1)
        return camera
    }
}

/// A coarse picture of which part shows where, for placing labels.
struct SolidMask {
    static let step: Float = 8

    let wide: Int
    let tall: Int
    /// The part in front at each place, or -1.
    private(set) var front: [Int32]
    private(set) var depth: [Float]
    /// Every place something reaches, glass and what moves through included.
    private(set) var covered: [Bool]

    init(_ size: CGSize) {
        wide = max(1, Int((Float(size.width) / Self.step).rounded(.up)))
        tall = max(1, Int((Float(size.height) / Self.step).rounded(.up)))
        front = Array(repeating: -1, count: wide * tall)
        depth = Array(repeating: .infinity, count: wide * tall)
        covered = Array(repeating: false, count: wide * tall)
    }

    /// Draws a mesh's triangles; `part` nil only covers.
    mutating func draw(_ mesh: SolidMesh, _ place: simd_float4x4, _ camera: SolidCamera, _ size: CGSize, part: Int?) {
        let corners = mesh.positions.map { point -> SIMD3<Float> in
            var at = camera.project(place.moving(point), size)
            at.x /= Self.step
            at.y /= Self.step
            return at
        }
        for list in [mesh.triangles, mesh.sections] {
            for index in stride(from: 0, to: list.count - 2, by: 3) {
                fill(corners[Int(list[index])], corners[Int(list[index + 1])], corners[Int(list[index + 2])], part)
            }
        }
    }

    /// Covers the outline around a part's outermost points: near enough for what only passes by.
    mutating func sweep(_ reach: [SIMD3<Float>], _ place: simd_float4x4, _ camera: SolidCamera, _ size: CGSize, part: Int?) {
        let points = reach.map { point -> SIMD3<Float> in
            let at = camera.project(place.moving(point), size)
            return SIMD3(at.x / Self.step, at.y / Self.step, at.z)
        }.sorted { $0.x != $1.x ? $0.x < $1.x : $0.y < $1.y }
        guard points.count > 2 else { return }
        func half(_ points: [SIMD3<Float>]) -> [SIMD3<Float>] {
            var line: [SIMD3<Float>] = []
            for point in points {
                while line.count > 1 {
                    let (a, b) = (line[line.count - 2], line[line.count - 1])
                    if (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x) > 0 { break }
                    line.removeLast()
                }
                line.append(point)
            }
            return line.dropLast()
        }
        let around = half(points) + half(points.reversed())
        for index in around.indices.dropFirst().dropLast() { fill(around[0], around[index], around[index + 1], part) }
    }

    private mutating func fill(_ a: SIMD3<Float>, _ b: SIMD3<Float>, _ c: SIMD3<Float>, _ part: Int?) {
        let left = max(0, Int(min(a.x, b.x, c.x).rounded(.down))), right = min(Float(wide - 1), max(a.x, b.x, c.x))
        let top = max(0, Int(min(a.y, b.y, c.y).rounded(.down))), bottom = min(Float(tall - 1), max(a.y, b.y, c.y))
        guard right >= 0, bottom >= 0, left <= Int(right), top <= Int(bottom) else { return }
        // A sliver still covers the places its corners are in.
        for corner in [a, b, c] {
            let (x, y) = (Int(corner.x), Int(corner.y))
            if corner.x >= 0, corner.y >= 0, x < wide, y < tall { mark(y * wide + x, corner.z, part) }
        }
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
        guard abs(area) > 1e-5 else { return }
        for y in top...Int(bottom) {
            for x in left...Int(right) {
                let (px, py) = (Float(x) + 0.5, Float(y) + 0.5)
                let u = ((px - a.x) * (c.y - a.y) - (py - a.y) * (c.x - a.x)) / area
                let v = ((b.x - a.x) * (py - a.y) - (b.y - a.y) * (px - a.x)) / area
                if u >= 0, v >= 0, u + v <= 1 { mark(y * wide + x, a.z + u * (b.z - a.z) + v * (c.z - a.z), part) }
            }
        }
    }

    private mutating func mark(_ index: Int, _ far: Float, _ part: Int?) {
        covered[index] = true
        if let part, far < depth[index] {
            depth[index] = far
            front[index] = Int32(part)
        }
    }

    /// The places where one of `parts` is in front, each with how deep inside its own area it is.
    func spots(of parts: Set<Int>) -> [(x: Int, y: Int, inside: Int)] {
        func own(_ x: Int, _ y: Int) -> Bool {
            x >= 0 && y >= 0 && x < wide && y < tall && parts.contains(Int(front[y * wide + x]))
        }
        var found: [(x: Int, y: Int, inside: Int)] = []
        for y in 0..<tall {
            for x in 0..<wide where own(x, y) {
                var inside = 0
                while inside < 6, own(x - inside - 1, y), own(x + inside + 1, y), own(x, y - inside - 1), own(x, y + inside + 1) {
                    inside += 1
                }
                found.append((x, y, inside))
            }
        }
        return found
    }
}

/// How many covered places any rectangle holds, at once.
struct SolidCover {
    private let wide: Int
    private let tall: Int
    private var sums: [Int32]

    init(_ mask: SolidMask) {
        wide = mask.wide
        tall = mask.tall
        sums = Array(repeating: 0, count: (wide + 1) * (tall + 1))
        for y in 0..<tall {
            var row: Int32 = 0
            for x in 0..<wide {
                row += mask.covered[y * wide + x] ? 1 : 0
                sums[(y + 1) * (wide + 1) + x + 1] = sums[y * (wide + 1) + x + 1] + row
            }
        }
    }

    /// The free width to the left and the right of everything covered.
    func sides(in size: CGSize) -> (left: CGFloat, right: CGFloat) {
        let step = CGFloat(SolidMask.step)
        let columns = (0..<wide).filter { count(in: CGRect(x: (CGFloat($0) + 0.1) * step, y: 0, width: step * 0.8, height: size.height)) > 0 }
        guard let first = columns.first, let last = columns.last else { return (0, 0) }
        return (CGFloat(first) * step, max(0, size.width - CGFloat(last + 1) * step))
    }

    func count(in rect: CGRect) -> Int {
        func clamp(_ value: CGFloat, _ limit: Int, _ rule: FloatingPointRoundingRule) -> Int {
            min(limit, max(0, Int((value / CGFloat(SolidMask.step)).rounded(rule))))
        }
        let (left, right) = (clamp(rect.minX, wide, .down), clamp(rect.maxX, wide, .up))
        let (top, bottom) = (clamp(rect.minY, tall, .down), clamp(rect.maxY, tall, .up))
        guard left < right, top < bottom else { return 0 }
        let row = wide + 1
        return Int(sums[bottom * row + right] - sums[top * row + right] - sums[bottom * row + left] + sums[top * row + left])
    }
}

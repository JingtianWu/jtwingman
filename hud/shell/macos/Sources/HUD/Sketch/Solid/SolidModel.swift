import AppKit
import simd

/// One 3D model on the board: what each sentence made of it, how it is seen and where its labels
/// are. `SolidScene` draws the bodies; the labels are the board's own lettering.
@MainActor
final class SolidModel {
    /// A label as it shows now, in the model's own area of the board.
    struct Label {
        let entry: Int
        let text: String
        var middle: CGPoint
        var anchor: CGPoint
        var share: Float
        var strong: Bool
    }

    /// How a step looks once it is done.
    private struct Layout {
        var camera: SolidCamera
        var labels: [Int: CGPoint] = [:]
        /// Where each label's line ends: a way from its part's middle, or a place along a rod.
        var anchors: [Int: SIMD3<Float>] = [:]
        /// How far up and down each label may go with its part and stay clear of the model.
        var slides: [Int: ClosedRange<CGFloat>] = [:]
        /// How high each label's line ends on average, as its part moves.
        var levels: [Int: CGFloat] = [:]
        /// What stands still, for labels that go along with a moving part.
        var still: SolidCover?
        var foot: (middle: SIMD3<Float>, radius: Float) = (.zero, 1)
    }

    static let labelSize: CGFloat = 36
    private static let swayPeriod = 13.0

    let frame: CGRect
    private let marks: [SolidMark]
    let script: SolidScript
    /// Each entry's surface, whole; what a cut takes out of it depends on the view.
    let meshes: [SolidMesh]
    let centers: [SIMD3<Float>]
    private let reach: [[SIMD3<Float>]]
    /// The side each cut opens to, in the part's frame.
    private(set) var cutSides: [Int: SIMD3<Float>] = [:]
    /// Entries that go round or along a way wide enough for their label to go with them.
    private var movers: Set<Int> = []
    private var layouts: [Layout] = []
    private var still = false
    private var cutMeshes: [Int: (cut: Float, mesh: SolidMesh)] = [:]
    /// How far above or below its part each moving label is.
    private var glides: [Int: CGFloat] = [:]
    /// The lowest point and the widest reach of the model, for the stage it stands on.
    private(set) var foot: (middle: SIMD3<Float>, radius: Float) = (.zero, 1)

    /// The time its movement has reached. It goes on by itself, except while a sentence plays a part
    /// of it: then it follows the sentence.
    private(set) var time = 0.0
    /// The step whose part of the movement it follows.
    private var playing: Int?

    /// The side sunlight comes from, and how much of the light it is.
    private(set) var sun: (side: SolidAxis?, share: Float) = (nil, 0)

    private(set) var camera = SolidCamera(turn: 25, tilt: 16)
    private(set) var pose: SolidPose
    private(set) var labels: [Label] = []

    /// A straight upright pipe of unit length and width, for parts placed by their ends.
    static let rod = SolidMesh.turned([SIMD2(0, 0), SIMD2(0.5, 0), SIMD2(0.5, 1), SIMD2(0, 1)], loop: false, cut: nil, segments: 36)
    static let tip = SolidMesh.turned([SIMD2(0, 0), SIMD2(0.5, 0), SIMD2(0, 1)], loop: false, cut: nil, segments: 24)

    /// `before` is the same model as told so far: what it worked out is kept.
    init(_ marks: [SolidMark], frame: CGRect, after before: SolidModel? = nil) {
        self.frame = frame
        self.marks = marks
        let script = SolidScript(marks)
        self.script = script
        let same = before.map { zip($0.marks, marks).prefix { $0 == $1 }.count } ?? 0
        let kept = before?.script.shared(with: script) ?? 0
        let known = before?.meshes ?? []
        meshes = script.entries.enumerated().map { index, entry in
            index < kept ? known[index]
                : entry.part.ends == nil ? entry.part.mesh() : Self.rod
        }
        centers = zip(script.entries, meshes).map { entry, mesh in
            guard !mesh.positions.isEmpty else { return .zero }
            return entry.part.ends == nil ? (mesh.low + mesh.high) / 2 : SIMD3(0, 0.5, 0)
        }
        reach = zip(script.entries, meshes).map { entry, mesh in
            guard let ends = entry.part.ends else { return mesh.reach }
            return [SIMD3(0, 0, 0), SIMD3(0, 1, 0)].flatMap { at in
                [SIMD3(ends.thick, 0, 0), SIMD3(-ends.thick, 0, 0), SIMD3(0, 0, ends.thick), SIMD3(0, 0, -ends.thick)].map { at + $0 }
            }
        }
        pose = SolidPose(script, shares: script.steps.map { _ in 0 }, clock: 0, centers: centers)
        if let before, same > 0 {
            layouts = Array(before.layouts.prefix(same))
            cutSides = before.cutSides.filter { $0.key < kept }
            movers = before.movers.filter { $0 < kept }
        }
        if let before { (time, playing) = (before.time, before.playing) }
        for step in script.steps.indices.dropFirst(same) { layouts.append(layOut(step)) }
    }

    /// The time of its movement after `passed` more seconds, when the sentences are `told`.
    private func advance(_ passed: Double, _ told: [Double], ended: Bool) {
        guard let step = told.lastIndex(where: { $0 > 0 }), let play = script.steps[step].play, !(ended && told[step] >= 1)
        else {
            playing = nil
            time += passed
            return
        }
        if playing != step, let round = script.longestRound {
            // Whole rounds away is the same moment, so it never winds back through them.
            time = play.from + remainder(time - play.from, round)
        }
        playing = step
        let goal = play.from + (play.to - play.from) * told[step]
        // Close behind the sentence, so it sets off and stops softly.
        time += (goal - time) * (1 - exp(-passed / 0.12))
    }

    /// Moves everything to where the sentences have got to: `told` is how much of each step's
    /// sentence has been heard, `passed` the seconds since the last time, and `clock` sways the view.
    func update(shares: [Double], told: [Double], passed: Double, clock: Double, still: Bool, ended: Bool) {
        advance(passed, told, ended: ended)
        let reached = shares.lastIndex { $0 > 0 } ?? 0
        // At rest it shows the middle of what its sentence plays.
        let rest = script.steps[reached].play.map { ($0.from + $0.to) / 2 } ?? 0
        pose = SolidPose(script, shares: shares, clock: still ? rest : time, centers: centers)
        guard var seen = layouts.first?.camera else { return }
        foot = layouts[0].foot
        sun = (script.steps[0].view.light, script.steps[0].view.light == nil ? 0 : 1)
        for step in layouts.indices.dropFirst().prefix(reached) {
            let share = lead(step, shares)
            seen = seen.toward(layouts[step].camera, share)
            foot.middle += (layouts[step].foot.middle - foot.middle) * share
            foot.radius += (layouts[step].foot.radius - foot.radius) * share
            let light = script.steps[step].view.light
            sun = (light ?? sun.side, sun.share + ((light == nil ? 0 : 1) - sun.share) * share)
        }
        if !still {
            // Never quite still, so depth always shows.
            let sway = clock / Self.swayPeriod * 2 * .pi
            seen.turn += 4.5 * Float(sin(sway))
            seen.tilt += 1.2 * Float(sin(sway * 0.7))
        }
        camera = seen
        self.still = still
        let found = script.entries.indices.compactMap { index in label(index, shares, reached).map { (index, $0) } }
        labels = spaced(found, layouts[reached])
    }

    /// The parts that come into place between two moments, each by its size beside the whole.
    func landed(from before: [Double], to after: [Double]) -> [Float] {
        guard before.count == after.count, before != after else { return [] }
        return script.entries.indices.compactMap { index in
            let entry = script.entries[index]
            guard entry.part.isDrawn, entry.removed.map({ after[$0] == 0 }) ?? true, script.built(index, before) < 0.94,
                  script.built(index, after) >= 0.94
            else { return nil }
            let size = entry.part.ends == nil ? length(meshes[index].high - meshes[index].low) : 0
            return min(1, size / max(2.4 * foot.radius, 1e-4))
        }
    }

    /// The labelled entry the pointer is on.
    var hovered: Int?

    func isHovered(_ index: Int) -> Bool {
        hovered.map { script.members(of: $0).contains(index) } ?? false
    }

    /// The labelled part or group at a point of the model's area, and its label: where its label
    /// is, or where it is the nearest part to the eye. What is seen through glass counts too.
    func labelled(at point: CGPoint, _ shares: [Double]) -> (entry: Int, name: String)? {
        if let label = labels.first(where: { label in
            let size = Self.size(label.text)
            return label.share > 0.6 && CGRect(
                x: label.middle.x - size.width / 2, y: label.middle.y - size.height / 2, width: size.width, height: size.height)
                .insetBy(dx: -10, dy: -6).contains(point)
        }) { return (label.entry, label.text) }

        let shown = Set(labels.filter { $0.share > 0.6 }.map(\.entry))
        guard !shown.isEmpty else { return nil }
        let from = camera.position
        let toward = camera.point(SIMD3(Float(point.x), Float(point.y), camera.distance), frame.size) - from
        var hits: [(index: Int, far: Float)] = []
        for index in script.entries.indices where script.entries[index].part.isDrawn && script.built(index, shares) >= 1 {
            let places = pose.copies[index].filter { copy in
                let seen = reach[index].map { camera.project(copy.moving($0), frame.size) }
                return (seen.map(\.x).min() ?? 0) <= Float(point.x) && (seen.map(\.x).max() ?? -1) >= Float(point.x)
                    && (seen.map(\.y).min() ?? 0) <= Float(point.y) && (seen.map(\.y).max() ?? -1) >= Float(point.y)
            }
            guard !places.isEmpty else { continue }
            let mesh = shownMesh(index, cut(index, shares).rounded())
            let far = places.compactMap { copy -> Float? in
                let inside = drawn(index, copy).inverse
                return mesh.hit(from: inside.moving(from), toward: inside.turning(toward))
            }.min()
            if let far { hits.append((index, far)) }
        }
        for hit in hits.sorted(by: { $0.far < $1.far }) {
            var entry: Int? = hit.index
            while let current = entry {
                if shown.contains(current), let name = labels.first(where: { $0.entry == current })?.text { return (current, name) }
                entry = script.entries[current].parent
            }
            if script.looks(hit.index, shares).last?.look.material != .glass { return nil }
        }
        return nil
    }

    private func shownMesh(_ index: Int, _ cut: Float) -> SolidMesh {
        if let known = cutMeshes[index], known.cut == cut { return known.mesh }
        let mesh = cutMesh(index, cut)
        cutMeshes[index] = (cut, mesh)
        return mesh
    }

    /// How a part looks now: its finish, between two when one takes over from the other.
    func finish(_ index: Int, _ shares: [Double]) -> SolidFinish {
        var finish: SolidFinish?
        for (look, share) in script.looks(index, shares) {
            let next = SolidFinish(look.material, look.tint)
            finish = finish?.toward(next, share) ?? next
        }
        return finish ?? SolidFinish(.dark, nil)
    }

    func cut(_ index: Int, _ shares: [Double]) -> Float {
        script.looks(index, shares).reduce(0) { cut, next in cut + (next.look.cut - cut) * next.share }
    }

    /// How much a part stands out (1) or back (-1) among highlighted ones.
    func emphasis(_ index: Int, _ shares: [Double]) -> Float {
        var value: Float = 0
        for (step, share) in shares.enumerated() where share > 0 {
            let chosen = script.steps[step].highlight
            let next: Float = chosen.isEmpty ? 0 : chosen.contains { script.members(of: $0).contains(index) } ? 1 : -1
            value += (next - value) * SolidScript.ease(Float(share) * 1.6)
        }
        return value
    }

    /// How far the view has come in a step. It goes ahead, so new parts arrive in full view.
    private func lead(_ step: Int, _ shares: [Double]) -> Float {
        SolidScript.ease(Float(shares[step]) * (1.4 + 0.3 * Float(script.steps[step].arrivals)))
    }

    // MARK: Layout

    private func layOut(_ step: Int) -> Layout {
        let shares = script.steps.indices.map { $0 <= step ? 1.0 : 0 }
        let size = frame.size
        let shown = script.entries.indices.filter { script.built($0, shares) > 0.5 && script.entries[$0].step <= step }
        let rest = SolidPose(script, shares: shares, clock: 0, centers: centers)
        let view = script.steps[step].view

        // Everywhere the parts go, so nothing moves out of the picture.
        let longest = shown.flatMap { script.looks($0, shares).last?.look.motions.map { abs($0.every) } ?? [] }.max()
        let moments = longest.map { every in (1..<9).map { Double(every) * Double($0) / 9 } } ?? []
        let poses = [rest] + moments.map { SolidPose(script, shares: shares, clock: $0, centers: centers) }
        func points(_ pose: SolidPose, _ index: Int) -> [SIMD3<Float>] {
            pose.copies[index].flatMap { copy in reach[index].map(copy.moving) }
        }
        var all = shown.flatMap { index in poses.flatMap { points($0, index) } }
        var foot = self.foot
        let standing = shown.flatMap { points(rest, $0) }
        if !all.isEmpty {
            let low = all.reduce(SIMD3(repeating: .infinity), simd_min), high = all.reduce(SIMD3(repeating: -.infinity), simd_max)
            let middle = SIMD3((low.x + high.x) / 2, low.y, (low.z + high.z) / 2)
            let radius = standing.map { hypot($0.x - middle.x, $0.z - middle.z) }.max() ?? 1
            foot = (middle, max(radius * 1.04, (high.y - low.y) * 0.2))
            if view.zoom <= 1, view.look == nil {
                all += (0..<12).map { index in
                    middle + SIMD3(sin(Float(index) * .pi / 6), 0, cos(Float(index) * .pi / 6)) * foot.radius * 1.08
                }
            }
        }

        let texts = shown.compactMap { index in script.looks(index, shares).last?.look.label.map { (index, $0) } }
        let sizes = texts.map { Self.size($0.1) }
        let wide = (sizes.map(\.width).max() ?? 0) + 3 * SolidLabels.gap
        // Room for labels goes beside a tall model, or above and below a wide one.
        let rooms: [SIMD2<Float>] = texts.isEmpty ? [SIMD2(0.92, 0.95)] : [
            SIMD2(Float(max(0.4, 1 - 2 * wide / size.width)), 0.95), SIMD2(0.95, Float(max(0.4, 1 - 130 / size.height))),
        ]
        var target = all
        if let look = view.look.flatMap({ script.index[$0] }) {
            let inside = script.members(of: look).flatMap { points(rest, $0) }
            if !inside.isEmpty { target = inside }
        }
        let aspect = Float(size.width / size.height)
        func fit(_ room: SIMD2<Float>) -> SolidCamera {
            var camera = SolidCamera.fitting(all, view, aspect: aspect, room: room)
            if view.look != nil {
                camera.center = (target.reduce(SIMD3(repeating: .infinity), simd_min) + target.reduce(SIMD3(repeating: -.infinity), simd_max)) / 2
            }
            return camera
        }
        var layout = Layout(camera: rooms.map(fit).min { $0.distance < $1.distance } ?? SolidCamera(turn: view.turn, tilt: view.tilt))
        for index in shown where cutSides[index] == nil && (script.looks(index, shares).last?.look.cut ?? 0) > 0 {
            if let place = rest.copies[index].first { cutSides[index] = normalize(place.inverse.turning(layout.camera.toViewer)) }
        }

        for (index, _) in texts where !movers.contains(index) {
            let path = poses.compactMap { pose in pose.center(index, centers).map { layout.camera.project($0, size) } }
            let xs = path.map(\.x), ys = path.map(\.y)
            if let low = xs.min(), let high = xs.max(), let top = ys.min(), let bottom = ys.max(),
               hypot(high - low, bottom - top) > Float(size.width) * 0.16 { movers.insert(index) }
        }
        layout.foot = foot
        guard !texts.isEmpty else { return layout }
        for shrink in [1, 0.92, 0.84, 0.76] as [Float] {
            layout.camera = rooms.map { fit($0 * shrink) }.min { $0.distance < $1.distance } ?? layout.camera
            if placeLabels(&layout, texts, sizes, shown, poses, shares, step) { break }
        }
        return layout
    }

    /// False when a label found no place.
    private func placeLabels(
        _ layout: inout Layout, _ texts: [(Int, String)], _ sizes: [CGSize], _ shown: [Int], _ poses: [SolidPose],
        _ shares: [Double], _ step: Int) -> Bool
    {
        let size = frame.size
        var mask = SolidMask(size), glass = SolidMask(size), still = SolidMask(size), passed = SolidMask(size)
        for index in shown where script.entries[index].part.isDrawn {
            let look = script.looks(index, shares).last?.look
            let mesh = cutMesh(index, look?.cut ?? 0)
            let clear = look?.material == .glass
            for copy in poses[0].copies[index] {
                let place = drawn(index, copy)
                mask.draw(mesh, place, layout.camera, size, part: clear ? nil : index)
                if clear { glass.draw(mesh, place, layout.camera, size, part: index) }
            }
            let moves = poses.dropFirst().contains { $0.copies[index] != poses[0].copies[index] }
            for pose in moves ? poses.dropFirst() : [] {
                for copy in pose.copies[index] {
                    mask.sweep(reach[index], copy, layout.camera, size, part: nil)
                    passed.sweep(reach[index], copy, layout.camera, size, part: index)
                }
            }
            if !moves || !script.members(of: index).contains(where: movers.contains) {
                for copy in poses[0].copies[index] { still.draw(mesh, drawn(index, copy), layout.camera, size, part: nil) }
            }
        }
        layout.still = SolidCover(still)
        layout.slides = [:]
        layout.labels = [:]
        layout.anchors = [:]
        var wanted: [SolidLabels.Wanted] = [], touches: [(CGPoint) -> SIMD3<Float>] = []
        let before = layouts.last
        for ((index, _), labelSize) in zip(texts, sizes) {
            let members = Set(script.members(of: index))
            var spots = mask.spots(of: members)
            var source = mask
            if spots.isEmpty {
                spots = glass.spots(of: members)
                source = glass
            }
            let middle = poses[0].center(index, centers) ?? .zero
            // A long thin part is shown by its middle, others by the side nearest the label.
            let part = script.entries[index].part
            let isLong = if case .pipe = part.form { true } else { part.ends != nil }
            let mean = spots.map { SIMD2(Float($0.x), Float($0.y)) }.reduce(.zero, +) / Float(max(spots.count, 1))
            let center = layout.camera.project(middle, size)
            let side = CGPoint(x: center.x >= Float(size.width) / 2 - 8 ? size.width : 0, y: CGFloat(center.y))
            let seen = part.ends == nil ? nil : clearest(index, members, shown, poses, layout.camera)
            /// The best place on the part for a line to `label`, and how far away it is.
            func touch(_ label: CGPoint) -> SIMD3<Float> {
                if let seen { return seen }
                let goal = SIMD2(Float(label.x), Float(label.y)) / SolidMask.step
                func worth(_ spot: (x: Int, y: Int, inside: Int)) -> Float {
                    let at = SIMD2(Float(spot.x), Float(spot.y))
                    // Where another part moves past, the line would end on the wrong one.
                    let other = passed.front[spot.y * passed.wide + spot.x]
                    return Float(min(spot.inside, 3)) * 5 - (isLong ? 0 : distance(at, goal) * 0.6)
                        - distance(at, mean) * (isLong ? 1 : 0.2) - (other >= 0 && !members.contains(Int(other)) ? 60 : 0)
                }
                guard let best = spots.max(by: { worth($0) < worth($1) }) else { return center }
                return SIMD3(
                    (Float(best.x) + 0.5) * SolidMask.step, (Float(best.y) + 0.5) * SolidMask.step,
                    source.depth[best.y * source.wide + best.x])
            }
            touches.append(touch)
            let front = mask.front, wide = mask.wide, tall = mask.tall
            func over(_ from: CGPoint, _ to: CGPoint) -> CGFloat {
                let length = hypot(to.x - from.x, to.y - from.y), steps = Int(length / CGFloat(SolidMask.step))
                guard steps > 0 else { return 0 }
                var crossed = 0
                for step in 0...steps {
                    let share = CGFloat(step) / CGFloat(steps)
                    let (x, y) = (Int((from.x + (to.x - from.x) * share) / 8), Int((from.y + (to.y - from.y) * share) / 8))
                    guard x >= 0, y >= 0, x < wide, y < tall else { continue }
                    let part = front[y * wide + x]
                    if part >= 0, !members.contains(Int(part)) { crossed += 1 }
                }
                return CGFloat(crossed * 8)
            }
            wanted.append(SolidLabels.Wanted(id: index, size: labelSize, anchor: side, over: over, last: before?.labels[index]))
        }
        let cover = SolidCover(mask)
        // Once the labels have places, each line ends on the side of its part that faces its label;
        // the labels then settle around those ends.
        for round in 0..<3 {
            for (position, label) in wanted.enumerated() {
                let goal = round == 0 ? label.anchor : layout.labels[label.id] ?? label.anchor
                attach(&layout, label.id, touches[position](goal), poses)
                let level = layout.levels[label.id] ?? goal.y
                wanted[position].anchor = CGPoint(x: anchor(label.id, layout, poses[0], layout.camera)?.x ?? goal.x, y: level)
                let heights = poses.compactMap { anchor(label.id, layout, $0, layout.camera)?.y }
                wanted[position].travel = (level - (heights.min() ?? level), (heights.max() ?? level) - level)
            }
            let standing = wanted.filter { !movers.contains($0.id) }
            // The first rounds only find which side each label goes to.
            let fine = round == 2 ? SolidLabels.step : SolidLabels.step * 3
            layout.labels = SolidLabels.place(standing, around: cover, in: size, step: fine)
            if layout.labels.count < standing.count {
                // Too little room for each to have its whole way to itself.
                layout.labels = SolidLabels.place(standing.map { label in
                    var label = label
                    label.travel = (0, 0)
                    return label
                }, around: cover, in: size, step: fine)
            }
        }
        for label in wanted {
            if let middle = layout.labels[label.id] { layout.slides[label.id] = SolidLabels.slide(label.size, at: middle, around: cover, in: size) }
        }
        return layout.labels.count == wanted.count(where: { !movers.contains($0.id) })
    }

    /// The place along a rod that others moving past hide least, as it is at rest; nil for one
    /// that nothing passes.
    private func clearest(_ index: Int, _ members: Set<Int>, _ shown: [Int], _ poses: [SolidPose], _ camera: SolidCamera) -> SIMD3<Float>? {
        let moving = shown.filter { other in
            !members.contains(other) && script.entries[other].part.isDrawn
                && poses.contains { $0.copies[other] != poses[0].copies[other] }
        }
        guard !moving.isEmpty else { return nil }
        let places = stride(from: Float(0.1), through: 0.9, by: 0.1).map { SIMD3<Float>(0, $0, 0) }
        var hidden = places.map { abs($0.y - 0.5) }
        for pose in poses {
            guard let rod = pose.copies[index].first else { return nil }
            var mask = SolidMask(frame.size)
            for other in moving {
                for copy in pose.copies[other] { mask.sweep(reach[other], copy, camera, frame.size, part: other) }
            }
            for (position, place) in places.enumerated() {
                let at = camera.project(rod.moving(place), frame.size)
                let (x, y) = (Int(at.x / SolidMask.step), Int(at.y / SolidMask.step))
                guard x >= 0, y >= 0, x < mask.wide, y < mask.tall, mask.depth[y * mask.wide + x] < at.z else { continue }
                hidden[position] += 1
            }
        }
        guard let best = places.indices.min(by: { hidden[$0] < hidden[$1] }), let rod = poses[0].copies[index].first else { return nil }
        return camera.project(rod.moving(places[best]), frame.size)
    }

    /// Fixes the end of a label's line to the place `at` on its part.
    private func attach(_ layout: inout Layout, _ index: Int, _ at: SIMD3<Float>, _ poses: [SolidPose]) {
        let touched = layout.camera.point(at, frame.size)
        layout.anchors[index] = script.entries[index].part.ends == nil ? touched - (poses[0].center(index, centers) ?? .zero)
            : (poses[0].copies[index].first?.inverse.moving(touched) ?? .zero)
        let path = poses.compactMap { anchor(index, layout, $0, layout.camera) }
        layout.levels[index] = path.map(\.y).reduce(0, +) / CGFloat(max(path.count, 1))
    }

    /// Where a label's line ends on the picture.
    private func anchor(_ index: Int, _ layout: Layout, _ pose: SolidPose, _ camera: SolidCamera) -> CGPoint? {
        guard let own = layout.anchors[index], let copy = pose.copies[index].first, let middle = pose.center(index, centers) else { return nil }
        let seen = camera.project(script.entries[index].part.ends == nil ? middle + own : copy.moving(own), frame.size)
        return CGPoint(x: CGFloat(seen.x), y: CGFloat(seen.y))
    }

    /// A copy's place as its mesh needs it: rods are as thick as their part says.
    func drawn(_ index: Int, _ copy: simd_float4x4) -> simd_float4x4 {
        guard let ends = script.entries[index].part.ends else { return copy }
        return copy * simd_float4x4(diagonal: SIMD4(ends.thick, 1, ends.thick, 1))
    }

    func cutMesh(_ index: Int, _ cut: Float) -> SolidMesh {
        guard cut > 0.5, let side = cutSides[index] else { return meshes[index] }
        return script.entries[index].part.mesh(cut: cut, viewer: side)
    }

    // MARK: Labels

    static func size(_ text: String) -> CGSize {
        let line = CTLineCreateWithAttributedString(NSAttributedString(
            string: text, attributes: [.font: SketchStyle.font(labelSize, bold: true)]))
        return CGSize(width: CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil)).rounded(.up) + 4, height: labelSize * 1.2)
    }

    private func label(_ index: Int, _ shares: [Double], _ reached: Int) -> Label? {
        let looks = script.looks(index, shares)
        guard let text = looks.last(where: { $0.look.label != nil })?.look.label else { return nil }
        var share: Float = 0
        for (look, weight) in looks { share += ((look.label == text ? 1 : 0) - share) * weight }
        let parts = script.members(of: index).filter { script.entries[$0].part.isDrawn }
        let built = parts.map { script.built($0, shares) }.min() ?? 0
        share *= SolidScript.ease((built - 0.5) / 0.5)
        guard share > 0.01, pose.copies[index].first != nil, let middle = pose.center(index, centers) else { return nil }
        let size = frame.size
        var anchor = CGPoint.zero, at: CGPoint?
        for step in layouts.indices.prefix(reached + 1) {
            guard let next = self.anchor(index, layouts[step], pose, camera) else { continue }
            let weight = at == nil ? 1 : CGFloat(lead(step, shares))
            anchor = CGPoint(x: anchor.x + (next.x - anchor.x) * weight, y: anchor.y + (next.y - anchor.y) * weight)
            if movers.contains(index) {
                at = .zero
            } else if let place = layouts[step].labels[index] {
                // It dims while it moves to another place.
                if let from = at, weight > 0, weight < 1, hypot(place.x - from.x, place.y - from.y) > 60 {
                    share *= Float(abs(2 * weight - 1))
                    at = weight < 0.5 ? from : place
                } else {
                    at = place
                }
            }
        }
        guard var place = at else { return nil }
        if !still, let slide = layouts[reached].slides[index], let level = layouts[reached].levels[index] {
            // It goes up and down beside a part that moves.
            let moved = (anchor.y - level) * CGFloat(lead(reached, shares))
            place.y = min(max(place.y + moved, min(slide.lowerBound, place.y)), max(slide.upperBound, place.y))
        }
        let strong = emphasis(index, shares) > 0.5 || hovered == index
        if movers.contains(index) {
            // Above or below its part, a little farther where something is in the way; unseen while
            // nowhere is clear.
            let center = camera.project(middle, size)
            let points = parts.flatMap { part in pose.copies[part].prefix(1).flatMap { copy in reach[part].map { camera.project(copy.moving($0), size) } } }
            guard let top = points.map(\.y).min(), let bottom = points.map(\.y).max() else { return nil }
            let box = Self.size(text)
            let x = CGFloat(center.x), high = CGFloat(top) - box.height / 2, low = CGFloat(bottom) + box.height / 2
            var places: [CGPoint] = []
            for away in stride(from: CGFloat(12), through: 72, by: 12) {
                places += [CGPoint(x: x, y: high - away), CGPoint(x: x, y: low + away)]
            }
            func cover(_ middle: CGPoint) -> CGFloat {
                let frame = CGRect(x: middle.x - box.width / 2, y: middle.y - box.height / 2, width: box.width, height: box.height).insetBy(dx: -6, dy: -4)
                let others = layouts[reached].labels.contains { other, at in
                    guard other != index, let text = script.looks(other, shares).last?.look.label else { return false }
                    let size = Self.size(text)
                    return CGRect(x: at.x - size.width / 2, y: at.y - size.height / 2, width: size.width, height: size.height).intersects(frame)
                }
                return others ? 1 : min(1, CGFloat(layouts[reached].still?.count(in: frame) ?? 0) / 3)
            }
            var best: (place: CGPoint, cover: CGFloat) = (places[0], .infinity)
            for place in places where best.cover > 0 {
                let cover = cover(place)
                if cover < best.cover { best = (place, cover) }
            }
            // It glides from one place to the next.
            let offset = best.place.y - CGFloat(center.y)
            let glide = still ? offset : (glides[index] ?? offset) + (offset - (glides[index] ?? offset)) * 0.14
            glides[index] = glide
            place = CGPoint(x: best.place.x, y: CGFloat(center.y) + glide)
            share *= Float(1 - best.cover)
            anchor = place
        }
        return share > 0.01 ? Label(entry: index, text: text, middle: place, anchor: anchor, share: share, strong: strong) : nil
    }

    /// Labels that slid toward each other keep their order and their distance.
    private func spaced(_ found: [(Int, Label)], _ layout: Layout) -> [Label] {
        var labels = found
        // One on its way out has no place any more, and pushes none.
        let order = labels.indices.filter { !movers.contains(labels[$0].0) && layout.labels[labels[$0].0] != nil }
            .sorted { (layout.labels[labels[$0].0]?.y ?? 0) < (layout.labels[labels[$1].0]?.y ?? 0) }
        for _ in 0..<4 {
            for (position, upper) in order.enumerated() {
                for lower in order.dropFirst(position + 1) {
                    let (a, b) = (labels[upper].1, labels[lower].1)
                    let (one, other) = (Self.size(a.text), Self.size(b.text))
                    guard abs(a.middle.x - b.middle.x) < (one.width + other.width) / 2 + SolidLabels.gap,
                          abs((layout.labels[labels[upper].0]?.y ?? 0) - (layout.labels[labels[lower].0]?.y ?? 0)) > one.height * 0.9
                    else { continue }
                    let short = (one.height + other.height) / 2 + 4 - (b.middle.y - a.middle.y)
                    guard short > 0 else { continue }
                    labels[upper].1.middle.y -= short / 2
                    labels[lower].1.middle.y += short / 2
                }
            }
        }
        return labels.map(\.1)
    }

    /// Draws the labels and their lines, in board units from the board's top left.
    func drawLabels(in context: CGContext) {
        for label in labels {
            let size = Self.size(label.text)
            let middle = CGPoint(x: frame.minX + label.middle.x, y: frame.minY + label.middle.y)
            let anchor = CGPoint(x: frame.minX + label.anchor.x, y: frame.minY + label.anchor.y)
            let box = CGRect(x: middle.x - size.width / 2, y: middle.y - size.height / 2, width: size.width, height: size.height)
            context.saveGState()
            context.setAlpha(CGFloat(label.share))
            if label.anchor != label.middle {
                let joint = SolidLabels.joint(box, anchor)
                let reach = CGFloat(min(1, label.share * 1.6))
                let end = CGPoint(x: anchor.x + (joint.x - anchor.x) * reach, y: anchor.y + (joint.y - anchor.y) * reach)
                for (width, color, strength) in [(5.0, SketchStyle.surface, 0.5), (1.8, SketchStyle.goldHot, label.strong ? 1 : 0.8)] {
                    context.setLineWidth(width)
                    context.setStrokeColor(color.withAlphaComponent(strength).cgColor)
                    context.move(to: anchor)
                    context.addLine(to: end)
                    context.strokePath()
                }
                for (radius, color) in [(5.5, SketchStyle.surface), (3.6, SketchStyle.goldHot)] {
                    context.setFillColor(color.cgColor)
                    context.fillEllipse(in: CGRect(x: anchor.x - radius, y: anchor.y - radius, width: 2 * radius, height: 2 * radius))
                }
            }
            if hovered == label.entry { SketchBoard.light(box, in: context) }
            context.setShadow(offset: .zero, blur: 7, color: SketchStyle.surface.cgColor)
            SketchText(
                label.text, size: Self.labelSize, bold: true, color: label.strong ? SketchStyle.goldHot : SketchStyle.textPrimary,
                anchor: middle, align: .middle, width: 2000, maxLines: 1
            ).draw(1, in: context)
            context.restoreGState()
        }
    }
}

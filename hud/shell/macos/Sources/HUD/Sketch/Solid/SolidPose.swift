import Foundation
import simd

/// A place, a direction and a size.
struct SolidPlace: Equatable {
    var at = SIMD3<Float>()
    var turn = simd_quatf(ix: 0, iy: 0, iz: 0, r: 1)
    var scale: Float = 1

    var matrix: simd_float4x4 {
        var matrix = simd_float4x4(turn)
        matrix.columns.0 *= scale
        matrix.columns.1 *= scale
        matrix.columns.2 *= scale
        matrix.columns.3 = SIMD4(at, 1)
        return matrix
    }

    func toward(_ other: SolidPlace, _ share: Float) -> SolidPlace {
        if share <= 0 { return self }
        if share >= 1 { return other }
        return SolidPlace(
            at: at + (other.at - at) * share, turn: simd_slerp(turn, other.turn, share),
            scale: scale + (other.scale - scale) * share)
    }
}

/// How one part looks and moves from one sentence on.
struct SolidLook: Equatable {
    var at: SIMD3<Float>
    var turn: SIMD3<Float>
    var scale: Float = 1
    var material: SolidMaterial
    var tint: SolidTint?
    var motions: [SolidMotion]
    var cut: Float
    var label: String?

    init(_ part: SolidPart) {
        at = part.at
        turn = part.turn
        material = part.material
        tint = part.tint
        motions = part.motions
        cut = part.cut
        label = part.label
    }

    mutating func apply(_ edit: SolidEdit) {
        at = edit.at ?? at
        turn = edit.turn ?? turn
        scale = edit.scale ?? scale
        material = edit.material ?? material
        tint = edit.tint ?? tint
        motions = edit.motions ?? motions
        cut = edit.cut ?? cut
        if let label = edit.label { self.label = label.isEmpty ? nil : label }
    }
}

/// A model as the sentences so far have told it: every part with what each step changed.
struct SolidScript {
    struct Entry {
        let part: SolidPart
        let parent: Int?
        /// The step that brings the part, and its turn among the parts that step brings.
        let step: Int
        let order: Int
        var looks: [(step: Int, look: SolidLook)]
        var removed: Int?
    }

    struct Step {
        /// How many parts the step brings one after another.
        var arrivals = 0
        var highlight: Set<Int> = []
        var view: SolidView
        /// How much of the movement passes while the step's sentence is spoken; nil lets it go on.
        var play: SolidPlay?
    }

    private(set) var entries: [Entry] = []
    private(set) var steps: [Step] = []
    private(set) var index: [String: Int] = [:]

    init(_ marks: [SolidMark]) {
        for mark in marks {
            let number = steps.count
            var step: Step
            switch mark {
            case let .place(_, _, parts, view, play):
                step = Step(view: view, play: play)
                bring(parts, &step, number)
            case let .change(_, change):
                step = Step(highlight: steps.last?.highlight ?? [], view: change.view ?? steps.last?.view ?? SolidView(),
                    play: change.play)
                for id in change.remove {
                    if let found = index[id] { entries[found].removed = number }
                }
                bring(change.parts, &step, number)
                for edit in change.edits {
                    guard let found = index[edit.id], var look = entries[found].looks.last?.look else { continue }
                    look.apply(edit)
                    entries[found].looks.append((number, look))
                }
                if let ids = change.highlight { step.highlight = Set(ids.compactMap { index[$0] }) }
            }
            steps.append(step)
        }
    }

    private mutating func bring(_ parts: [SolidPart], _ step: inout Step, _ number: Int) {
        for part in parts where index[part.id] == nil || entries[index[part.id]!].removed != nil {
            let parent = part.parent.flatMap { index[$0] }
            if part.parent != nil, parent == nil { continue }
            index[part.id] = entries.count
            entries.append(Entry(
                part: part, parent: parent, step: number, order: step.arrivals, looks: [(number, SolidLook(part))]))
            if part.isDrawn { step.arrivals += 1 }
        }
    }

    /// The longest round of all its motions; those that go together share it.
    var longestRound: Double? {
        entries.flatMap { $0.looks.flatMap { $0.look.motions.map { Double(abs($0.every)) } } }.max()
    }

    /// How many entries from the first are the same in both.
    func shared(with other: SolidScript) -> Int {
        zip(entries, other.entries).prefix { $0.part == $1.part && $0.step == $1.step }.count
    }

    /// The parts inside a group, at any depth, and the part itself.
    func members(of entry: Int) -> [Int] {
        entries.indices.filter { candidate in
            var at: Int? = candidate
            while let current = at {
                if current == entry { return true }
                at = entries[current].parent
            }
            return false
        }
    }

    /// How far a part is built, 0 to 1, when its steps are `shares` done.
    func built(_ index: Int, _ shares: [Double]) -> Float {
        let entry = entries[index]
        var built = Self.arrival(of: entry.order, among: steps[entry.step].arrivals, at: shares[entry.step])
        if let removed = entry.removed { built = min(built, 1 - Self.ease(Float(min(1, shares[removed] * 1.6)))) }
        return entry.parent.map { min(built, isGone($0, shares) ? 0 : 1) } ?? built
    }

    private func isGone(_ index: Int, _ shares: [Double]) -> Bool {
        if let removed = entries[index].removed, shares[removed] > 0.5 { return true }
        return entries[index].parent.map { isGone($0, shares) } ?? false
    }

    /// Parts start one after another, each before the last has quite finished.
    static func arrival(of order: Int, among count: Int, at share: Double) -> Float {
        guard share > 0 else { return 0 }
        guard share < 1, count > 0 else { return 1 }
        let overlap = min(1.8, Double(count))
        return Float(min(1, max(0, (share * (Double(count) - 1 + overlap) - Double(order)) / overlap)))
    }

    static func ease(_ share: Float) -> Float {
        let t = min(1, max(0, share))
        return t * t * (3 - 2 * t)
    }

    /// The part's looks in force, each with how far it has taken over from the ones before.
    func looks(_ index: Int, _ shares: [Double]) -> [(look: SolidLook, share: Float)] {
        var found: [(look: SolidLook, share: Float)] = []
        for (step, look) in entries[index].looks {
            let share = step == entries[index].step ? 1 : Self.ease(Float(shares[step]))
            if share >= 1 { found.removeAll() }
            if share > 0 { found.append((look, share)) }
        }
        return found
    }
}

/// Where every copy of every part is at one moment.
struct SolidPose {
    /// The copies of each entry, in the model's frame.
    private(set) var copies: [[simd_float4x4]]
    private let script: SolidScript
    private let shares: [Double]
    private let clock: Float
    /// Places are worked out once, in whatever order parts ask for each other.
    private var known: Set<Int> = []

    /// `clock` runs every motion; a still model is at 0.
    init(_ script: SolidScript, shares: [Double], clock: Double, centers: [SIMD3<Float>]) {
        self.script = script
        self.shares = shares
        self.clock = Float(clock)
        copies = Array(repeating: [], count: script.entries.count)
        for index in script.entries.indices { place(index, centers) }
    }

    /// The middle of one of an entry's copies.
    func center(_ index: Int, _ centers: [SIMD3<Float>], copy: Int = 0) -> SIMD3<Float>? {
        copies[index].indices.contains(copy) ? copies[index][copy].moving(centers[index]) : nil
    }

    private mutating func place(_ index: Int, _ centers: [SIMD3<Float>]) {
        guard known.insert(index).inserted else { return }
        let entry = script.entries[index]
        if let parent = entry.parent { place(parent, centers) }
        let parents = entry.parent.map { copies[$0] } ?? [matrix_identity_float4x4]
        if let ends = entry.part.ends {
            for case let .part(id) in [ends.from, ends.to] {
                if let found = script.index[id] { place(found, centers) }
            }
            copies[index] = parents.enumerated().compactMap { copy, parent in
                func point(_ end: SolidEnd) -> SIMD3<Float>? {
                    switch end {
                    case let .point(at): parent.moving(at)
                    // In a group with copies, each copy joins the parts beside it.
                    case let .part(id): script.index[id].flatMap { found in
                        center(found, centers, copy: copies[found].count == parents.count ? copy : 0)
                    }
                    }
                }
                guard let from = point(ends.from), let to = point(ends.to) else { return nil }
                return Self.span(from, to)
            }
            return
        }
        let looks = script.looks(index, shares)
        for case let .orbit(around?, _) in looks.flatMap({ $0.look.motions.map(\.kind) }) {
            if let found = script.index[around] { place(found, centers) }
        }
        let count = entry.part.copies?.count ?? 1
        copies[index] = parents.flatMap { parent in
            (0..<count).map { copy in
                var place: SolidPlace?
                for (look, share) in looks {
                    let next = local(look, entry.part, copy: copy, of: count, parent, centers)
                    place = place?.toward(next, share) ?? next
                }
                return parent * (place ?? SolidPlace()).matrix
            }
        }
    }

    /// A unit upright solid stretched from one point to another: y runs along it.
    private static func span(_ from: SIMD3<Float>, _ to: SIMD3<Float>) -> simd_float4x4 {
        let way = to - from
        let size = max(length(way), 1e-4)
        let up = way / size
        let side = normalize(cross(abs(up.y) < 0.95 ? SIMD3(0, 1, 0) : SIMD3(1, 0, 0), up))
        return simd_float4x4(columns: (
            SIMD4(side, 0), SIMD4(up * size, 0), SIMD4(cross(side, up), 0), SIMD4(from, 1)))
    }

    private func local(
        _ look: SolidLook, _ part: SolidPart, copy: Int, of count: Int, _ parent: simd_float4x4,
        _ centers: [SIMD3<Float>]) -> SolidPlace
    {
        var place = SolidPlace(at: look.at, turn: Self.rotation(look.turn), scale: look.scale)
        var around: simd_quatf?
        var offset: Float = 0
        switch part.copies {
        case let .row(_, step)?: place.at += step * Float(copy)
        case let .around(_, axis, sweep)?:
            let each = abs(sweep) >= 359.9 ? sweep / Float(count) : sweep / Float(max(count - 1, 1))
            around = simd_quatf(angle: each * Float(copy) * .pi / 180, axis: axis.vector)
        case .spread?: offset = Float(copy) / Float(count)
        case nil: break
        }
        // A circle of copies turns as one, around its own middle.
        if let around {
            place.at = around.act(place.at)
            place.turn = around * place.turn
        }
        for motion in look.motions {
            let round = motion.round(at: clock, offset: offset)
            let angle = round * 2 * .pi
            switch motion.kind {
            case let .spin(axis):
                let turn = simd_quatf(angle: angle.truncatingRemainder(dividingBy: 2 * .pi), axis: axis.vector)
                if around != nil {
                    place.at = turn.act(place.at)
                    place.turn = turn * place.turn
                } else {
                    place.turn = place.turn * turn
                }
            case let .orbit(id, axis):
                var middle = SIMD3<Float>()
                if let id, let found = script.index[id], let center = center(found, centers) {
                    // The distance kept is the one the parts were placed at.
                    middle = parent.inverse.moving(center)
                    place.at += middle - rest(found)
                }
                let turn = simd_quatf(angle: angle.truncatingRemainder(dividingBy: 2 * .pi), axis: axis.vector)
                place.at = middle + turn.act(place.at - middle)
            case let .travel(points, curved, closed):
                let line = curved ? SolidOutline.smooth(points, closed: closed, steps: 10) : closed ? points + [points[0]] : points
                let share = round - floor(round)
                place.at = Self.along(line, share)
                // It comes and goes at the ends of an open path instead of jumping back.
                if !closed { place.scale *= SolidScript.ease(min(share, 1 - share) * 12) }
            case let .bob(by, rod):
                var share = (1 - cos(angle)) / 2
                if let rod, case let crank = length(by) / 2, crank > 0, rod > crank {
                    // The rod leans as the crank turns, which pulls its end a little farther.
                    let lean = crank * sin(angle)
                    share += (rod - (rod * rod - lean * lean).squareRoot()) / (2 * crank)
                }
                place.at += by * share
            case let .pulse(amount):
                place.scale *= 1 + amount * sin(angle)
            case .show:
                break
            }
        }
        return place
    }

    /// How much of an entry is seen, 0 to 1: parts that show only for a while fade in and away, and
    /// what is in their group with them.
    func presence(_ index: Int) -> Float {
        var seen: Float = 1
        var at: Int? = index
        while let current = at {
            var own: Float = 1
            for (look, share) in script.looks(current, shares) {
                var next: Float = 1
                for motion in look.motions where motion.kind == .show && motion.during != nil {
                    let done = motion.round(at: clock)
                    let share = done - floor(done)
                    next *= SolidScript.ease(min(share, 1 - share) * 7)
                }
                own += (next - own) * share
            }
            seen *= own
            at = script.entries[current].parent
        }
        return seen
    }

    private func rest(_ index: Int) -> SIMD3<Float> {
        script.looks(index, shares).last?.look.at ?? .zero
    }

    /// Degrees about x, then y, then z.
    static func rotation(_ degrees: SIMD3<Float>) -> simd_quatf {
        let angles = degrees * .pi / 180
        return simd_quatf(angle: angles.z, axis: SIMD3(0, 0, 1)) * simd_quatf(angle: angles.y, axis: SIMD3(0, 1, 0))
            * simd_quatf(angle: angles.x, axis: SIMD3(1, 0, 0))
    }

    static func along(_ line: [SIMD3<Float>], _ share: Float) -> SIMD3<Float> {
        let lengths = zip(line, line.dropFirst()).map { distance($0, $1) }
        var left = lengths.reduce(0, +) * min(1, max(0, share))
        for (index, size) in lengths.enumerated() {
            if left <= size { return line[index] + (line[index + 1] - line[index]) * (size > 0 ? left / size : 0) }
            left -= size
        }
        return line.last ?? .zero
    }
}

extension simd_float4x4 {
    func moving(_ point: SIMD3<Float>) -> SIMD3<Float> {
        let moved = self * SIMD4(point, 1)
        return SIMD3(moved.x, moved.y, moved.z)
    }

    func turning(_ way: SIMD3<Float>) -> SIMD3<Float> {
        let turned = self * SIMD4(way, 0)
        return SIMD3(turned.x, turned.y, turned.z)
    }
}

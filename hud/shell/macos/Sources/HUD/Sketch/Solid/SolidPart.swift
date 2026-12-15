import CoreGraphics
import simd

/// What a sketch does with a 3D model: places one on the board, or changes one already there.
enum SolidMark: Equatable {
    case place(model: String, CGRect, parts: [SolidPart], view: SolidView, play: SolidPlay?)
    case change(model: String, SolidChange)

    var model: String {
        switch self {
        case let .place(model, _, _, _, _), let .change(model, _): model
        }
    }

    /// How long the mark takes at its own pace: parts come one after another.
    var seconds: Double {
        switch self {
        case let .place(_, _, parts, _, _): Self.seconds(parts)
        case let .change(_, change):
            max(change.view != nil || !change.edits.isEmpty || change.highlight != nil ? 1.5 : 0.8, Self.seconds(change.parts))
        }
    }

    private static func seconds(_ parts: [SolidPart]) -> Double {
        let drawn = parts.filter(\.isDrawn).count
        return drawn == 0 ? 0 : 0.7 + 0.42 * Double(drawn)
    }
}

/// The seconds of a model's movement that pass while a sentence is spoken.
struct SolidPlay: Decodable, Equatable {
    let from: Double
    let to: Double

    init(from: Double, to: Double) {
        self.from = from
        self.to = to
    }

    init(from decoder: Decoder) throws {
        var values = try decoder.unkeyedContainer()
        from = try values.decode(Double.self)
        to = try values.decode(Double.self)
    }
}

/// How a model is seen, in degrees: `turn` around it, `tilt` from level (0) to above (90).
struct SolidView: Decodable, Equatable {
    var turn: Float = 25
    var tilt: Float = 16
    var zoom: Float = 1
    /// The part in the middle, or nil for the whole model.
    var look: String?
    /// The side sunlight comes from, or nil for light that flatters from every side.
    var light: SolidAxis?
}

/// A later sentence's change to a model. What it does not name stays as it was.
struct SolidChange: Decodable, Equatable {
    var parts: [SolidPart] = []
    var edits: [SolidEdit] = []
    var remove: [String] = []
    /// The parts that stand out from now on; nil leaves them as they were.
    var highlight: [String]?
    var view: SolidView?
    var play: SolidPlay?

    private enum Keys: String, CodingKey { case parts, edits, remove, highlight, view, play }

    init(parts: [SolidPart] = [], edits: [SolidEdit] = [], remove: [String] = [], highlight: [String]? = nil, view: SolidView? = nil,
        play: SolidPlay? = nil)
    {
        self.parts = parts
        self.edits = edits
        self.remove = remove
        self.highlight = highlight
        self.view = view
        self.play = play
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        parts = try values.decode([SolidPart.Lenient].self, forKey: .parts).compactMap(\.part)
        edits = try values.decode([SolidEdit].self, forKey: .edits)
        remove = try values.decode([String].self, forKey: .remove)
        highlight = try values.decodeIfPresent([String].self, forKey: .highlight)
        view = try values.decodeIfPresent(SolidView.self, forKey: .view)
        play = try values.decodeIfPresent(SolidPlay.self, forKey: .play)
    }
}

/// What a later sentence changes about one part.
struct SolidEdit: Decodable, Equatable {
    let id: String
    var at: SIMD3<Float>?
    var turn: SIMD3<Float>?
    var scale: Float?
    var material: SolidMaterial?
    var tint: SolidTint?
    var motions: [SolidMotion]?
    var cut: Float?
    /// Empty takes the label away.
    var label: String?
}

enum SolidMaterial: String, Decodable { case dark, metal, gold, shiny, matte, glass, glow }

enum SolidTint: String, Decodable, CaseIterable {
    case gold, white, gray, black, red, orange, yellow, green, teal, blue, purple, pink, brown
}

/// A direction a part stands along or turns about.
enum SolidAxis: String, Decodable {
    case x, y, z
    case minusX = "-x", minusY = "-y", minusZ = "-z"

    var vector: SIMD3<Float> {
        switch self {
        case .x: SIMD3(1, 0, 0)
        case .y: SIMD3(0, 1, 0)
        case .z: SIMD3(0, 0, 1)
        case .minusX: SIMD3(-1, 0, 0)
        case .minusY: SIMD3(0, -1, 0)
        case .minusZ: SIMD3(0, 0, -1)
        }
    }
}

/// One end of a straight pipe or an arrow: a part it stays joined to, or a point.
enum SolidEnd: Decodable, Equatable {
    case part(String)
    case point(SIMD3<Float>)

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if let id = try? value.decode(String.self) {
            self = .part(id)
        } else {
            self = .point(try value.decode(SIMD3<Float>.self))
        }
    }
}

/// Movement that goes on while the model shows. `every` is the seconds one round takes.
struct SolidMotion: Decodable, Equatable {
    enum Kind: Equatable {
        case spin(SolidAxis)
        /// Around another part, or around the origin of its group.
        case orbit(around: String?, SolidAxis)
        case travel([SIMD3<Float>], curved: Bool, closed: Bool)
        /// With `rod`, as a crank drives it through a rod that long.
        case bob(SIMD3<Float>, rod: Float?)
        case pulse(Float)
        /// Seen only during its share of the round.
        case show
    }

    let kind: Kind
    let every: Float
    /// Where in its round it starts, 0 to 1.
    let phase: Float
    /// The share of its round it happens in; for the rest of it the part waits.
    let during: ClosedRange<Float>?

    private enum Keys: String, CodingKey { case motion, every, phase, during, rod, axis, around, points, curved, closed, by, amount }

    init(_ kind: Kind, every: Float, phase: Float = 0, during: ClosedRange<Float>? = nil) {
        self.kind = kind
        self.every = every
        self.phase = phase
        self.during = during
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        every = try values.decode(Float.self, forKey: .every)
        phase = try values.decode(Float.self, forKey: .phase)
        during = try values.decodeIfPresent(SolidPlay.self, forKey: .during)
            .flatMap { $0.from < $0.to ? Float($0.from)...Float($0.to) : nil }
        switch try values.decode(String.self, forKey: .motion) {
        case "spin": kind = .spin(try values.decode(SolidAxis.self, forKey: .axis))
        case "orbit":
            kind = try .orbit(
                around: values.decodeIfPresent(String.self, forKey: .around), values.decode(SolidAxis.self, forKey: .axis))
        case "travel":
            kind = try .travel(
                values.decode([SIMD3<Float>].self, forKey: .points), curved: values.decode(Bool.self, forKey: .curved),
                closed: values.decode(Bool.self, forKey: .closed))
        case "bob":
            kind = try .bob(values.decode(SIMD3<Float>.self, forKey: .by), rod: values.decodeIfPresent(Float.self, forKey: .rod))
        case "pulse": kind = .pulse(try values.decode(Float.self, forKey: .amount))
        case "show": kind = .show
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .motion, in: values, debugDescription: "unknown motion \(other)")
        }
    }

    /// How many rounds it has done at `clock`, where each happens in its share of the time.
    func round(at clock: Float, offset: Float = 0) -> Float {
        let round = phase + offset + clock / every
        guard let during else { return round }
        let whole = floor(round)
        return whole + min(1, max(0, (round - whole - during.lowerBound) / (during.upperBound - during.lowerBound)))
    }
}

/// Copies of a part: in a row, around an axis of its group, or spread along the path it travels.
enum SolidRepeat: Decodable, Equatable {
    case row(count: Int, step: SIMD3<Float>)
    case around(count: Int, axis: SolidAxis, sweep: Float)
    case spread(count: Int)

    private enum Keys: String, CodingKey { case layout, count, step, axis, sweep }

    var count: Int {
        switch self {
        case let .row(count, _), let .around(count, _, _), let .spread(count): count
        }
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        let count = try values.decode(Int.self, forKey: .count)
        switch try values.decode(String.self, forKey: .layout) {
        case "row": self = .row(count: count, step: try values.decode(SIMD3<Float>.self, forKey: .step))
        case "around":
            self = try .around(
                count: count, axis: values.decode(SolidAxis.self, forKey: .axis),
                sweep: values.decode(Float.self, forKey: .sweep))
        default: self = .spread(count: count)
        }
    }
}

/// One part of a model, in the model's own units: x to the right, y up, z toward the viewer.
struct SolidPart: Decodable, Equatable {
    enum Form: Equatable {
        case group
        case box(SIMD3<Float>, hollow: Float)
        case ball(SIMD3<Float>, hollow: Float)
        case cylinder(SIMD3<Float>, hollow: Float)
        case cone(SIMD3<Float>, top: Float, hollow: Float)
        case tube(SIMD3<Float>, hollow: Float)
        case ring(SIMD3<Float>)
        case capsule(SIMD3<Float>, hollow: Float)
        case pipe([SIMD3<Float>], thick: Float, curved: Bool, closed: Bool)
        case rod(from: SolidEnd, to: SolidEnd, thick: Float)
        case arrow(from: SolidEnd, to: SolidEnd, thick: Float)
        case plate([SIMD2<Float>], thick: Float, curved: Bool)
        case turned([SIMD2<Float>], curved: Bool, hollow: Float)
        /// An area painted on a ball, in degrees east and north of its front.
        case patch(on: String, [SIMD2<Float>])
    }

    let id: String
    var parent: String?
    let form: Form
    var axis = SolidAxis.y
    var at = SIMD3<Float>()
    var turn = SIMD3<Float>()
    var material = SolidMaterial.dark
    var tint: SolidTint?
    var copies: SolidRepeat?
    var motions: [SolidMotion] = []
    /// Degrees taken out of the side toward the viewer.
    var cut: Float = 0
    var label: String?

    /// A part this shell does not know is left out; the rest of the model is built.
    struct Lenient: Decodable {
        let part: SolidPart?
        init(from decoder: Decoder) throws { part = try? SolidPart(from: decoder) }
    }

    private enum Keys: String, CodingKey {
        case id, parent, solid, axis, at, turn, material, tint, copies, motions, cut, label
        case size, hollow, top, points, thick, curved, closed, from, to, outline, profile, on
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        func number(_ key: Keys) throws -> Float { try values.decode(Float.self, forKey: key) }
        func flag(_ key: Keys) throws -> Bool { try values.decode(Bool.self, forKey: key) }
        func size() throws -> SIMD3<Float> { try values.decode(SIMD3<Float>.self, forKey: .size) }
        func flat(_ key: Keys) throws -> [SIMD2<Float>] { try values.decode([SIMD2<Float>].self, forKey: key) }
        func end(_ key: Keys) throws -> SolidEnd { try values.decode(SolidEnd.self, forKey: key) }
        id = try values.decode(String.self, forKey: .id)
        parent = try values.decodeIfPresent(String.self, forKey: .parent)
        axis = try values.decode(SolidAxis.self, forKey: .axis)
        at = try values.decode(SIMD3<Float>.self, forKey: .at)
        turn = try values.decode(SIMD3<Float>.self, forKey: .turn)
        material = try values.decode(SolidMaterial.self, forKey: .material)
        tint = try values.decodeIfPresent(SolidTint.self, forKey: .tint)
        copies = try values.decodeIfPresent(SolidRepeat.self, forKey: .copies)
        motions = try values.decode([SolidMotion].self, forKey: .motions)
        cut = try number(.cut)
        label = try values.decodeIfPresent(String.self, forKey: .label)
        switch try values.decode(String.self, forKey: .solid) {
        case "group": form = .group
        case "box": form = try .box(size(), hollow: number(.hollow))
        case "ball": form = try .ball(size(), hollow: number(.hollow))
        case "cylinder": form = try .cylinder(size(), hollow: number(.hollow))
        case "cone": form = try .cone(size(), top: number(.top), hollow: number(.hollow))
        case "tube": form = try .tube(size(), hollow: number(.hollow))
        case "ring": form = try .ring(size())
        case "capsule": form = try .capsule(size(), hollow: number(.hollow))
        case "pipe":
            form = try .pipe(
                values.decode([SIMD3<Float>].self, forKey: .points), thick: number(.thick), curved: flag(.curved),
                closed: flag(.closed))
        case "rod": form = try .rod(from: end(.from), to: end(.to), thick: number(.thick))
        case "arrow": form = try .arrow(from: end(.from), to: end(.to), thick: number(.thick))
        case "plate": form = try .plate(flat(.outline), thick: number(.thick), curved: flag(.curved))
        case "turned": form = try .turned(flat(.profile), curved: flag(.curved), hollow: number(.hollow))
        case "patch": form = try .patch(on: values.decode(String.self, forKey: .on), flat(.outline))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .solid, in: values, debugDescription: "unknown solid \(other)")
        }
    }
}

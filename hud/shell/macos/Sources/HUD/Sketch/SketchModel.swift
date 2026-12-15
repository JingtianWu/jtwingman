import Foundation

/// One spoken sentence of a sketch and what is drawn while it plays, as the backend's
/// `sketchBeat` voice event carries it. The backend has checked every value; the shell draws
/// what it knows and leaves out the rest.
struct SketchBeat: Decodable, Equatable {
    let sketchId: String
    let title: String
    /// The sketch adds to the drawing already on the display.
    let continues: Bool
    let index: Int
    let count: Int
    /// The voice reply that speaks the sentence: its audio drives the drawing.
    let replyId: String
    let text: String
    let marks: [SketchMark]

    private enum Keys: String, CodingKey {
        case sketchId, title, continues, index, count, replyId, text, marks
    }

    /// A mark this shell does not know is left out; the rest of the beat is drawn.
    private struct Lenient: Decodable {
        let mark: SketchMark?
        init(from decoder: Decoder) throws { mark = try? SketchMark(from: decoder) }
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        sketchId = try values.decode(String.self, forKey: .sketchId)
        title = try values.decode(String.self, forKey: .title)
        continues = try values.decode(Bool.self, forKey: .continues)
        index = try values.decode(Int.self, forKey: .index)
        count = try values.decode(Int.self, forKey: .count)
        replyId = try values.decode(String.self, forKey: .replyId)
        text = try values.decode(String.self, forKey: .text)
        marks = try values.decode([Lenient].self, forKey: .marks).compactMap(\.mark)
    }
}

/// One drawing of a beat, in the board's units, with what the model chose of its look.
struct SketchMark: Decodable, Equatable {
    enum Tone: String, Decodable { case main, strong, quiet, good, bad }

    enum Size: String, Decodable { case small, medium, large, huge }

    enum Align: String, Decodable { case start, middle, end }

    enum Focus: String, Decodable { case brackets, underline, shade }

    enum Shape: Equatable {
        case block(CGRect, text: String?, filled: Bool)
        case orb(CGRect, text: String?, filled: Bool)
        case trace([CGPoint], curved: Bool, closed: Bool, filled: Bool, arrow: Bool, moving: Bool)
        case link(from: CGPoint, to: CGPoint, bend: CGFloat, text: String?)
        case note(CGPoint, text: String, size: Size, align: Align)
        case focus(CGRect, style: Focus)
        case cells(CGRect, values: [String])
        /// A 3D model placed or changed.
        case solid(SolidMark)
    }

    let shape: Shape
    let tone: Tone
    let bold: Bool
    let dashed: Bool

    private enum Keys: String, CodingKey {
        case shape, tone, bold, dashed, x, y, w, h, text, filled, points, curved, closed, arrow, moving
        case from, to, bend, size, align, style, values, id, target, parts, view, play
    }

    private struct Point: Decodable {
        let x: CGFloat
        let y: CGFloat
        var cg: CGPoint { CGPoint(x: x, y: y) }
    }

    init(shape: Shape, tone: Tone = .main, bold: Bool = false, dashed: Bool = false) {
        self.shape = shape
        self.tone = tone
        self.bold = bold
        self.dashed = dashed
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        tone = try values.decode(Tone.self, forKey: .tone)
        bold = try values.decode(Bool.self, forKey: .bold)
        dashed = try values.decode(Bool.self, forKey: .dashed)
        func number(_ key: Keys) throws -> CGFloat { try values.decode(CGFloat.self, forKey: key) }
        func flag(_ key: Keys) throws -> Bool { try values.decode(Bool.self, forKey: key) }
        func rect() throws -> CGRect {
            try CGRect(x: number(.x), y: number(.y), width: number(.w), height: number(.h))
        }
        let text = try values.decodeIfPresent(String.self, forKey: .text)
        switch try values.decode(String.self, forKey: .shape) {
        case "block":
            shape = try .block(rect(), text: text, filled: flag(.filled))
        case "orb":
            shape = try .orb(rect(), text: text, filled: flag(.filled))
        case "trace":
            shape = try .trace(
                values.decode([Point].self, forKey: .points).map(\.cg), curved: flag(.curved),
                closed: flag(.closed), filled: flag(.filled), arrow: flag(.arrow),
                moving: values.decodeIfPresent(Bool.self, forKey: .moving) ?? false)
        case "link":
            shape = try .link(
                from: values.decode(Point.self, forKey: .from).cg,
                to: values.decode(Point.self, forKey: .to).cg, bend: number(.bend), text: text)
        case "note":
            shape = try .note(
                CGPoint(x: number(.x), y: number(.y)), text: text ?? "",
                size: values.decode(Size.self, forKey: .size),
                align: values.decode(Align.self, forKey: .align))
        case "focus":
            shape = try .focus(rect(), style: values.decode(Focus.self, forKey: .style))
        case "cells":
            shape = try .cells(rect(), values: values.decode([String].self, forKey: .values))
        case "model":
            shape = try .solid(.place(
                model: values.decode(String.self, forKey: .id), rect(),
                parts: values.decode([SolidPart.Lenient].self, forKey: .parts).compactMap(\.part),
                view: values.decode(SolidView.self, forKey: .view),
                play: values.decodeIfPresent(SolidPlay.self, forKey: .play)))
        case "change":
            shape = try .solid(.change(
                model: values.decode(String.self, forKey: .target), SolidChange(from: decoder)))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .shape, in: values, debugDescription: "unknown shape \(other)")
        }
    }
}

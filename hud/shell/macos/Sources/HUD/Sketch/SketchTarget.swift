import AppKit

/// Something named in a drawing that the user can click to ask about.
struct SketchTarget: Equatable {
    /// The words the drawing names it with. The model wrote them, so they are only ever a name.
    let name: String
    /// Where it is on the board, for a flat shape; a 3D part lights up itself.
    var frame: CGRect?
    /// The model and the entry of a 3D part.
    var part: Part?

    struct Part: Equatable {
        let model: String
        let entry: Int
    }

    private static let longestName = 40

    /// The question a click asks, naming the part and the drawing; nil when no name is left.
    static func question(about name: String, in title: String) -> String? {
        guard let part = plain(name) else { return nil }
        guard let drawing = plain(title) else { return "Tell me about “\(part)” in this drawing." }
        return "Tell me about “\(part)” in the drawing “\(drawing)”."
    }

    /// A name with nothing in it but letters, numbers, single spaces and a few marks, cut short.
    /// Without quotes, line breaks or the ends of sentences it cannot leave the quotation it is in.
    private static func plain(_ text: String) -> String? {
        let kept = text.unicodeScalars.map { scalar -> Character in
            CharacterSet.alphanumerics.contains(scalar) || "-+/%.°'".unicodeScalars.contains(scalar) ? Character(scalar) : " "
        }
        let words = String(kept).split(separator: " ").map { $0.trimmingCharacters(in: CharacterSet(charactersIn: ".'")) }
        let name = String(words.filter { !$0.isEmpty }.joined(separator: " ").prefix(longestName))
            .trimmingCharacters(in: .whitespaces)
        return name.contains(where: { $0.isLetter || $0.isNumber }) ? name : nil
    }
}

extension SketchMark {
    /// The named areas of a flat mark.
    var targets: [SketchTarget] {
        switch shape {
        case let .block(rect, text?, _), let .orb(rect, text?, _):
            return [SketchTarget(name: text, frame: rect)]
        case let .note(_, text, _, _):
            return wordsFrame.map { [SketchTarget(name: text, frame: $0)] } ?? []
        case let .cells(rect, values):
            let each = rect.width / CGFloat(max(values.count, 1))
            return values.enumerated().map { index, value in
                SketchTarget(name: value, frame: CGRect(x: rect.minX + each * CGFloat(index), y: rect.minY, width: each, height: rect.height))
            }
        case .block, .orb, .trace, .link, .focus, .solid:
            return []
        }
    }
}

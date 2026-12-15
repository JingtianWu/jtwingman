import Foundation

/// The part of a speech a caption holds at once. Long speech moves on phrase by phrase: at the end
/// of a sentence where one fits, else at a comma, else between words.
struct CaptionPhrase {
    private var start = 0
    private var shown = 0

    /// The caption once the first `heard` of the `known` words have been heard. `fits` says
    /// whether a text has room.
    mutating func caption(_ text: CaptionText, known: Int, heard: Int, fits: (String) -> Bool) -> String? {
        // The final text may be shorter than what came before it.
        if start >= known { start = 0 }
        guard heard > start else { return nil }
        while true {
            var end = Self.end(of: text, from: start, known: known, fits: fits)
            // Words already on the display are not moved to the next phrase.
            if shown > end, shown <= known, fits(text.string(start..<shown)) { end = shown }
            if heard <= end { break }
            start = end
            shown = end
        }
        shown = heard
        return text.string(start..<heard)
    }

    private static func end(of text: CaptionText, from start: Int, known: Int, fits: (String) -> Bool) -> Int {
        if fits(text.string(start..<known)) { return known }
        var low = start + 1, high = known
        while high - low > 1 {
            let middle = (low + high) / 2
            if fits(text.string(start..<middle)) { low = middle } else { high = middle }
        }
        let room = Double(text.length(start..<low))
        func last(_ endings: [CaptionText.Ending], within: Double, atLeast share: Double) -> Int? {
            (start + 1...low).last {
                let length = Double(text.length(start..<$0))
                return endings.contains(text.words[$0 - 1].ending) && length <= within && length >= share * room
            }
        }
        if let end = last([.sentence], within: room, atLeast: 0.35) { return end }
        if let end = last([.clause, .sentence], within: room, atLeast: 0.45) { return end }
        // A few words left over would flash by alone: share the sentence between the two phrases.
        let sentence = (low..<known).first { text.words[$0].ending == .sentence }.map { $0 + 1 } ?? known
        let length = Double(text.length(start..<sentence))
        if length < 1.4 * room, let end = last([.word, .clause, .sentence], within: length * 0.6, atLeast: 0.3) { return end }
        return low
    }
}

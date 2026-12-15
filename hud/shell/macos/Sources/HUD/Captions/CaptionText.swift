import Foundation

/// What JT says, split into the pieces a caption reveals one by one. Words follow the language:
/// Chinese has no spaces between them.
struct CaptionText: Equatable {
    /// What a word ends, so a caption can move on there.
    enum Ending: Equatable { case word, clause, sentence }

    struct Word: Equatable {
        /// Its place in the characters, with the punctuation around it but not the space after.
        let start: Int
        let end: Int
        /// How long it takes to say, next to the other words; about one for each Latin letter.
        let weight: Double
        let ending: Ending
    }

    private let characters: [Character]
    let words: [Word]

    init(_ text: String = "") {
        // Line breaks and runs of spaces in what the provider sends are not spoken.
        let text = text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        characters = Array(text)
        words = Self.split(text, characters)
    }

    /// The characters of some words, as they are written.
    func string(_ range: Range<Int>) -> String {
        guard !range.isEmpty else { return "" }
        return String(characters[words[range.lowerBound].start..<words[range.upperBound - 1].end])
    }

    /// How many characters some words take.
    func length(_ range: Range<Int>) -> Int {
        range.isEmpty ? 0 : words[range.upperBound - 1].end - words[range.lowerBound].start
    }

    private static func split(_ text: String, _ characters: [Character]) -> [Word] {
        var spoken: [Range<Int>] = []
        var index = text.startIndex, offset = 0
        text.enumerateSubstrings(in: text.startIndex..., options: [.byWords, .substringNotRequired]) { _, range, _, _ in
            let start = offset + text.distance(from: index, to: range.lowerBound)
            let end = start + text.distance(from: range.lowerBound, to: range.upperBound)
            (index, offset) = (range.upperBound, end)
            // "forty-eight" and "and/or" stay whole.
            if let last = spoken.last, start > last.upperBound,
               !characters[last.upperBound..<start].contains(where: { $0.isWhitespace || isWide($0) }),
               !isWide(characters[last.upperBound - 1]), !isWide(characters[start])
            {
                spoken[spoken.count - 1] = last.lowerBound..<end
            } else {
                spoken.append(start..<end)
            }
        }
        var words: [Word] = []
        var start = 0
        for (index, range) in spoken.enumerated() {
            let next = index + 1 < spoken.count ? spoken[index + 1].lowerBound : characters.count
            var end = range.upperBound
            // Punctuation goes with the word before it, unless it opens the next one.
            if index + 1 < spoken.count {
                end = next
                while end > range.upperBound, opens(characters[end - 1]) { end -= 1 }
                // A quote or sign after a space belongs to the word that follows.
                if let space = characters[range.upperBound..<next].lastIndex(where: \.isWhitespace) { end = space + 1 }
            } else {
                end = next
            }
            var written = end
            while written > range.upperBound, characters[written - 1].isWhitespace { written -= 1 }
            words.append(Word(
                start: start, end: written, weight: weight(characters[start..<written]),
                ending: ending(characters[range.upperBound..<written], last: written == characters.count || written < end)))
            start = end
        }
        return words
    }

    /// What the punctuation after a word ends. "3.5" and "jt.app" never come here: only a mark
    /// before a space, or a wide one, ends anything.
    private static func ending(_ marks: ArraySlice<Character>, last: Bool) -> Ending {
        if marks.contains(where: { "。！？…｡".contains($0) || (last && ".!?".contains($0)) }) { return .sentence }
        if marks.contains(where: { "，、；：—".contains($0) || (last && ",;:–-".contains($0)) }) { return .clause }
        return .word
    }

    private static func opens(_ character: Character) -> Bool {
        "([{<“‘«「『《〈（【〔$£€¥#@~".contains(character)
    }

    /// Chinese and Japanese characters and their punctuation, which take no spaces.
    private static func isWide(_ character: Character) -> Bool {
        guard let scalar = character.unicodeScalars.first else { return false }
        return scalar.properties.isIdeographic || (0x3000...0x30FF).contains(scalar.value)
            || (0xFF00...0xFFEF).contains(scalar.value)
    }

    private static func weight(_ word: ArraySlice<Character>) -> Double {
        // An abbreviation is said letter by letter.
        let spelled = word.filter(\.isLetter).count > 1 && word.allSatisfy { !$0.isLowercase }
        return word.reduce(1) { sum, character in
            guard let scalar = character.unicodeScalars.first else { return sum }
            if scalar.properties.isIdeographic { return sum + 3.2 }
            if character.isNumber { return sum + 5 }
            if character.isLetter { return sum + ((0x3040...0x30FF).contains(scalar.value) || (0xAC00...0xD7A3).contains(scalar.value) ? 2.4 : spelled && character.isUppercase ? 3 : 1) }
            return "%$£€¥&+=@#".contains(character) ? sum + 4 : sum
        }
    }
}

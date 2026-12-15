import Foundation
import Speech

/// One recognized word and when it was said, in seconds into the recognized audio.
struct WakeWordSegment: Sendable, Equatable {
    let text: String
    let start: TimeInterval
    let duration: TimeInterval
    let range: Range<String.Index>?

    init(text: String, start: TimeInterval, duration: TimeInterval, range: Range<String.Index>? = nil) {
        self.text = text
        self.start = start
        self.duration = duration
        self.range = range
    }

    var end: TimeInterval {
        self.start + self.duration
    }
}

struct WakeWordGateConfig: Sendable, Equatable {
    var triggers: [String]
    var minPostTriggerGap: TimeInterval
    var minCommandLength: Int

    init(
        triggers: [String],
        minPostTriggerGap: TimeInterval = 0.45,
        minCommandLength: Int = 1)
    {
        self.triggers = triggers
        self.minPostTriggerGap = minPostTriggerGap
        self.minCommandLength = minCommandLength
    }
}

struct WakeWordGateMatch: Sendable, Equatable {
    let triggerEndTime: TimeInterval
    let postGap: TimeInterval
    let command: String
    let trigger: String?

    init(
        triggerEndTime: TimeInterval,
        postGap: TimeInterval,
        command: String,
        trigger: String? = nil)
    {
        self.triggerEndTime = triggerEndTime
        self.postGap = postGap
        self.command = command
        self.trigger = trigger
    }
}

/// Finds a trigger phrase in recognized words: it counts only when a pause follows it before
/// the next word, so a mention inside a sentence doesn't wake.
enum WakeWordGate {
    private struct Token {
        let normalized: String
        let start: TimeInterval
        let end: TimeInterval
    }

    private struct TriggerTokens {
        let source: String
        let tokens: [String]
    }

    private struct MatchCandidate {
        let endIndex: Int
        let tokenCount: Int
        let triggerEnd: TimeInterval
        let gap: TimeInterval
        let trigger: String
    }

    static func match(
        transcript: String,
        segments: [WakeWordSegment],
        config: WakeWordGateConfig)
    -> WakeWordGateMatch? {
        let triggerTokens = self.normalizeTriggers(config.triggers)
        guard !triggerTokens.isEmpty else { return nil }

        let tokens = self.normalizeSegments(segments)
        guard !tokens.isEmpty else { return nil }

        let best = self.bestCandidate(
            triggers: triggerTokens,
            tokens: tokens,
            minimumGap: config.minPostTriggerGap)

        guard let best else { return nil }
        let command = self.commandText(transcript: transcript, segments: segments, triggerEndTime: best.triggerEnd)
        guard command.count >= config.minCommandLength else { return nil }
        return WakeWordGateMatch(
            triggerEndTime: best.triggerEnd,
            postGap: best.gap,
            command: command,
            trigger: best.trigger)
    }

    static func commandText(
        transcript _: String,
        segments: [WakeWordSegment],
        triggerEndTime: TimeInterval)
    -> String {
        let threshold = triggerEndTime + 0.001
        var commandWords: [String] = []
        commandWords.reserveCapacity(segments.count)
        for segment in segments where segment.start >= threshold {
            let normalized = normalizeToken(segment.text)
            if normalized.isEmpty { continue }
            commandWords.append(segment.text)
        }
        return commandWords.joined(separator: " ").trimmingCharacters(in: Self.whitespaceAndPunctuation)
    }

    static func matchesTextOnly(text: String, triggers: [String]) -> Bool {
        guard !text.isEmpty else { return false }
        let normalized = text.lowercased()
        for trigger in triggers {
            let token = self.normalizeToken(trigger)
            if token.isEmpty { continue }
            if normalized.contains(token) { return true }
        }
        return false
    }

    /// Where the first trigger in the words ends, pause or not; nil when no trigger is there or
    /// the recognizer gave its words no times. JT starts a turn's audio there.
    static func triggerEnd(segments: [WakeWordSegment], triggers: [String]) -> TimeInterval? {
        let tokens = self.normalizeSegments(segments)
        var best: (endIndex: Int, end: TimeInterval)?
        for trigger in self.normalizeTriggers(triggers) {
            let count = trigger.tokens.count
            guard count <= tokens.count else { continue }
            for index in 0...(tokens.count - count)
                where (0..<count).allSatisfy({ tokens[index + $0].normalized == trigger.tokens[$0] })
            {
                let endIndex = index + count - 1
                if best == nil || endIndex < best!.endIndex {
                    best = (endIndex, tokens[endIndex].end)
                }
                break
            }
        }
        guard let best, best.end > 0 else { return nil }
        return best.end
    }

    private static func normalizeTriggers(_ triggers: [String]) -> [TriggerTokens] {
        triggers.compactMap { trigger in
            let tokens = trigger
                .split(whereSeparator: { $0.isWhitespace })
                .map { self.normalizeToken(String($0)) }
                .filter { !$0.isEmpty }
            guard !tokens.isEmpty else { return nil }
            return TriggerTokens(source: tokens.joined(separator: " "), tokens: tokens)
        }
    }

    private static func bestCandidate(
        triggers: [TriggerTokens],
        tokens: [Token],
        minimumGap: TimeInterval)
    -> MatchCandidate? {
        var best: MatchCandidate?
        for trigger in triggers {
            for index in tokens.indices {
                guard let candidate = self.candidate(
                    trigger: trigger,
                    at: index,
                    tokens: tokens,
                    minimumGap: minimumGap)
                else { continue }
                if self.isPreferred(candidate, over: best) {
                    best = candidate
                }
            }
        }
        return best
    }

    private static func candidate(
        trigger: TriggerTokens,
        at index: Int,
        tokens: [Token],
        minimumGap: TimeInterval)
    -> MatchCandidate? {
        let count = trigger.tokens.count
        guard index + count < tokens.count else { return nil }
        guard (0..<count).allSatisfy({ tokens[index + $0].normalized == trigger.tokens[$0] }) else {
            return nil
        }

        let triggerEnd = tokens[index + count - 1].end
        let gap = tokens[index + count].start - triggerEnd
        guard gap >= minimumGap else { return nil }
        return MatchCandidate(
            endIndex: index + count - 1,
            tokenCount: count,
            triggerEnd: triggerEnd,
            gap: gap,
            trigger: trigger.source)
    }

    private static func isPreferred(_ candidate: MatchCandidate, over current: MatchCandidate?) -> Bool {
        guard let current else { return true }
        if candidate.endIndex != current.endIndex {
            return candidate.endIndex > current.endIndex
        }
        return candidate.tokenCount > current.tokenCount
    }

    private static func normalizeSegments(_ segments: [WakeWordSegment]) -> [Token] {
        segments.compactMap { segment in
            let normalized = self.normalizeToken(segment.text)
            guard !normalized.isEmpty else { return nil }
            return Token(
                normalized: normalized,
                start: segment.start,
                end: segment.end)
        }
    }

    private static func normalizeToken(_ token: String) -> String {
        token
            .trimmingCharacters(in: self.whitespaceAndPunctuation)
            .lowercased()
    }

    private static let whitespaceAndPunctuation = CharacterSet.whitespacesAndNewlines
        .union(.punctuationCharacters)
}

enum WakeWordSpeechSegments {
    static func from(transcription: SFTranscription, transcript: String) -> [WakeWordSegment] {
        transcription.segments.map { segment in
            let range = Range(segment.substringRange, in: transcript)
            return WakeWordSegment(
                text: segment.substring,
                start: segment.timestamp,
                duration: segment.duration,
                range: range)
        }
    }
}

/// Text-only matching for when word times can't decide: a transcript that begins with a trigger,
/// perhaps after a filler such as "uh", alone or with words after it.
enum WakeWordText {
    private static let whitespaceAndPunctuation = CharacterSet.whitespacesAndNewlines
        .union(.punctuationCharacters)
        .union(.symbols)
    private static let wakePrefixFillers: Set<String> = [
        "a", "ah", "eh", "er", "erm", "hey", "hmm", "huh", "mhm", "mm", "oh", "uh", "um",
        "yo", "呃", "嗯", "啊", "诶", "欸",
    ]

    static func normalizeToken(_ token: String) -> String {
        token
            .trimmingCharacters(in: self.whitespaceAndPunctuation)
            .lowercased()
    }

    static func normalizedTokens(_ text: String) -> [String] {
        text
            .split(whereSeparator: { $0.isWhitespace })
            .map { self.normalizeToken(String($0)) }
            .filter { !$0.isEmpty }
    }

    private static func isASCIIWordScalar(_ scalar: UnicodeScalar) -> Bool {
        scalar.isASCII && CharacterSet.alphanumerics.contains(scalar)
    }

    private static func requiresASCIIWordBoundaries(_ value: String) -> Bool {
        value.unicodeScalars.contains(where: self.isASCIIWordScalar)
    }

    private static func hasASCIIWordBoundaries(
        transcript: String,
        range: Range<String.Index>,
        trigger: String) -> Bool
    {
        guard self.requiresASCIIWordBoundaries(trigger) else { return true }

        if range.lowerBound > transcript.startIndex {
            let beforeIndex = transcript.index(before: range.lowerBound)
            let beforeScalars = transcript[beforeIndex].unicodeScalars
            if beforeScalars.contains(where: self.isASCIIWordScalar) {
                return false
            }
        }

        if range.upperBound < transcript.endIndex {
            let afterScalars = transcript[range.upperBound].unicodeScalars
            if afterScalars.contains(where: self.isASCIIWordScalar) {
                return false
            }
        }

        return true
    }

    private static func bestRawTriggerMatch(
        transcript: String,
        triggers: [String]) -> (range: Range<String.Index>, normalizedTrigger: String)?
    {
        var bestMatch: (range: Range<String.Index>, normalizedTrigger: String, tokenCount: Int)?

        for trigger in triggers {
            let normalizedTokens = self.normalizedTokens(trigger)
            guard !normalizedTokens.isEmpty else { continue }
            let rawTrigger = trigger.trimmingCharacters(in: self.whitespaceAndPunctuation)
            let tokenCount = normalizedTokens.count
            guard !rawTrigger.isEmpty else { continue }

            var searchStart = transcript.startIndex
            while searchStart < transcript.endIndex,
                  let range = transcript.range(
                      of: rawTrigger,
                      options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive],
                      range: searchStart..<transcript.endIndex)
            {
                defer {
                    searchStart = transcript.index(after: range.lowerBound)
                }
                guard self.hasASCIIWordBoundaries(
                    transcript: transcript,
                    range: range,
                    trigger: rawTrigger)
                else { continue }

                if let bestMatch {
                    if range.lowerBound > bestMatch.range.lowerBound { continue }
                    if range.lowerBound == bestMatch.range.lowerBound,
                       tokenCount <= bestMatch.tokenCount
                    {
                        continue
                    }
                }

                bestMatch = (range, normalizedTokens.joined(separator: " "), tokenCount)
                break
            }
        }

        return bestMatch.map { (range: $0.range, normalizedTrigger: $0.normalizedTrigger) }
    }

    static func startsWithTrigger(transcript: String, triggers: [String]) -> Bool {
        let tokens = self.normalizedTokens(transcript)
        guard !tokens.isEmpty else { return false }
        for trigger in triggers {
            let triggerTokens = self.normalizedTokens(trigger)
            guard !triggerTokens.isEmpty, tokens.count >= triggerTokens.count else { continue }
            if zip(triggerTokens, tokens.prefix(triggerTokens.count)).allSatisfy({ $0 == $1 }) {
                return true
            }
        }
        return false
    }

    static func textOnlyCommand(
        transcript: String,
        triggers: [String],
        minCommandLength: Int) -> String?
    {
        guard !transcript.isEmpty else { return nil }
        guard !self.normalizeToken(transcript).isEmpty else { return nil }
        guard WakeWordGate.matchesTextOnly(text: transcript, triggers: triggers) else { return nil }
        guard
            self.startsWithTrigger(transcript: transcript, triggers: triggers)
            || self.hasOnlyFillerBeforeTrigger(transcript: transcript, triggers: triggers)
        else { return nil }
        let trimmed = self.trimmedAfterTrigger(transcript, triggers: triggers)
        guard !self.isFillerOnly(trimmed) else { return nil }
        guard trimmed.count >= minCommandLength else { return nil }
        return trimmed
    }

    static func isTriggerOnly(transcript: String, triggers: [String]) -> Bool {
        guard WakeWordGate.matchesTextOnly(text: transcript, triggers: triggers) else { return false }
        guard
            self.startsWithTrigger(transcript: transcript, triggers: triggers)
            || self.hasOnlyFillerBeforeTrigger(transcript: transcript, triggers: triggers)
        else { return false }
        let trimmed = self.trimmedAfterTrigger(transcript, triggers: triggers)
        return trimmed.isEmpty || self.isFillerOnly(trimmed)
    }

    static func hasOnlyFillerBeforeTrigger(transcript: String, triggers: [String]) -> Bool {
        guard let match = self.bestRawTriggerMatch(transcript: transcript, triggers: triggers) else { return false }
        let prefixTokens = transcript[..<match.range.lowerBound]
            .split(whereSeparator: {
                $0.isWhitespace || self.whitespaceAndPunctuation.contains($0.unicodeScalars.first!)
            })
            .map { self.normalizeToken(String($0)) }
            .filter { !$0.isEmpty }
        return prefixTokens.allSatisfy { self.wakePrefixFillers.contains($0) }
    }

    private static func isFillerOnly(_ text: String) -> Bool {
        let tokens = text
            .split(whereSeparator: {
                $0.isWhitespace || self.whitespaceAndPunctuation.contains($0.unicodeScalars.first!)
            })
            .map { self.normalizeToken(String($0)) }
            .filter { !$0.isEmpty }
        return !tokens.isEmpty && tokens.allSatisfy { self.wakePrefixFillers.contains($0) }
    }

    static func matchedTriggerWord(transcript: String, triggers: [String]) -> String? {
        if let rawMatch = self.bestRawTriggerMatch(transcript: transcript, triggers: triggers) {
            return rawMatch.normalizedTrigger
        }

        let transcriptTokens = self.normalizedTokens(transcript)
        guard !transcriptTokens.isEmpty else { return nil }

        var bestStartIndex = Int.max
        var bestTokenCount = -1
        var bestTokens: [String]?

        for trigger in triggers {
            let triggerTokens = self.normalizedTokens(trigger)
            guard !triggerTokens.isEmpty, transcriptTokens.count >= triggerTokens.count else { continue }
            for index in 0...(transcriptTokens.count - triggerTokens.count) {
                let candidate = transcriptTokens[index..<(index + triggerTokens.count)]
                guard zip(triggerTokens, candidate).allSatisfy({ $0 == $1 }) else { continue }
                if index < bestStartIndex || (index == bestStartIndex && triggerTokens.count > bestTokenCount) {
                    bestStartIndex = index
                    bestTokenCount = triggerTokens.count
                    bestTokens = triggerTokens
                }
            }
        }

        return bestTokens?.joined(separator: " ")
    }

    /// The text after the first trigger found, or the text itself when none is.
    static func trimmedAfterTrigger(_ text: String, triggers: [String]) -> String {
        for trigger in triggers {
            let token = trigger.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !token.isEmpty else { continue }
            guard let range = text.range(
                of: token,
                options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive]) else { continue }
            let trimmed = text[range.upperBound...].trimmingCharacters(in: .whitespacesAndNewlines)
            return String(trimmed)
        }
        return text
    }

    /// A transcript that begins with a trigger and goes on, matched on its text alone.
    static func textOnlyFallbackMatch(transcript: String, triggers: [String], config: WakeWordGateConfig)
        -> WakeWordGateMatch?
    {
        guard let command = self.textOnlyCommand(
            transcript: transcript,
            triggers: triggers,
            minCommandLength: config.minCommandLength)
        else { return nil }
        return WakeWordGateMatch(
            triggerEndTime: 0,
            postGap: 0,
            command: command,
            trigger: self.matchedTriggerWord(transcript: transcript, triggers: triggers))
    }
}

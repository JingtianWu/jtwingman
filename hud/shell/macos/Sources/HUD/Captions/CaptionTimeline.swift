import Foundation

/// Which of JT's words have been heard, from the text a provider sends and what the player has
/// played. Providers give no time for a word, so it is worked out from how much of the reply's
/// sound has played: silence counts for nothing, and the words share the rest by their length.
/// Until all of a reply has arrived, a pace learned from earlier replies stands in.
struct CaptionTimeline {
    /// What is being said, or was said last.
    struct Speech: Equatable {
        let position: RealtimeAudioPosition
        let text: CaptionText
        /// How many of the words are complete; the last one may still grow.
        let known: Int
        /// How many have been heard, the one being said included.
        let heard: Int
    }

    private struct Part {
        let position: RealtimeAudioPosition
        var raw = ""
        var text = CaptionText()
        /// All of the words have arrived.
        var textDone = false
        var sound = CaptionSound()
        var progress: RealtimePlaybackProgress?
        var heard = 0
        /// The provider finished the reply: nothing more of it comes.
        var replyDone = false
        /// Stopped by the user: what comes of it now is never heard.
        var stopped = false

        var known: Int { textDone ? text.words.count : max(0, text.words.count - 1) }
        /// All of it has been heard.
        var finished: Bool { progress.map { $0.allReceived && $0.playedFrames >= $0.receivedFrames } ?? false }
        /// Sound that has begun and goes on, if only after a gap. A reply that failed ends where
        /// its audio does.
        var speaking: Bool {
            guard let progress, progress.playedFrames > 0, !stopped, !finished else { return false }
            return !replyDone || progress.playedFrames < progress.receivedFrames
        }
    }

    /// Speech's pace before any reply has been measured, in weight for each second of sound.
    static let usualPace = 16.0
    /// How much must be said past a pause before the next word shows.
    private static let afterPause = 2.0

    private(set) var speech: Speech?
    private var parts: [Part] = []
    /// Words that came before the audio they belong to was announced.
    private var early = (text: "", done: false)
    private var pace = usualPace

    var isSpeaking: Bool { parts.contains(where: \.speaking) }

    mutating func audioStarted(_ position: RealtimeAudioPosition) {
        guard !parts.contains(where: { $0.position == position }) else { return }
        var part = Part(position: position)
        part.raw = early.text
        part.text = CaptionText(early.text)
        part.textDone = early.done
        early = ("", false)
        parts.append(part)
    }

    /// 16-bit samples at `Voice.sampleRate`, as the player gets them.
    mutating func audio(_ samples: Data, at position: RealtimeAudioPosition) {
        audioStarted(position)
        guard let index = parts.firstIndex(where: { $0.position == position }) else { return }
        parts[index].sound.append(samples)
    }

    /// JT's words: an increment, then the whole text. The event names no reply; a provider sends
    /// a reply's words after announcing its audio and before ending it, so they belong to the
    /// latest audio whose words are not complete.
    mutating func transcript(_ text: String, final: Bool) {
        guard let index = parts.lastIndex(where: { !$0.textDone }) else {
            early = (final ? text : early.text + text, final)
            return
        }
        // An empty final text, which some replies end with, leaves the words there were.
        if !final { parts[index].raw += text } else if !text.isEmpty { parts[index].raw = text }
        parts[index].text = CaptionText(parts[index].raw)
        parts[index].textDone = final
        hear(index)
    }

    /// The provider ended a reply; nil when it does not say which. What a cancelled one had still
    /// to say is never heard.
    mutating func replyEnded(_ replyId: String?, cancelled: Bool = false) {
        early = ("", false)
        for index in parts.indices where replyId == nil || parts[index].position.replyId == replyId {
            if cancelled, !parts[index].finished { parts[index].stopped = true }
            parts[index].replyDone = true
            parts[index].textDone = true
            hear(index)
        }
        parts.removeAll { $0.replyDone && ($0.stopped || $0.finished) }
    }

    /// The player played more of a reply.
    mutating func played(_ progress: RealtimePlaybackProgress) {
        guard let index = parts.firstIndex(where: { $0.position == progress.position }) else { return }
        parts[index].progress = progress
        hear(index)
        if parts[index].finished, parts[index].replyDone { parts.remove(at: index) }
    }

    /// JT's speech was stopped: nothing that was still to come is ever heard.
    mutating func stop() {
        for index in parts.indices { parts[index].stopped = true }
        speech = nil
    }

    /// Another voice session; the pace of JT's voice is kept.
    mutating func reset() {
        self = CaptionTimeline(pace: pace)
    }

    init() {}

    private init(pace: Double) { self.pace = pace }

    /// Works out how many words have been heard, and makes the part what is being said.
    private mutating func hear(_ index: Int) {
        let part = parts[index]
        guard !part.stopped, let progress = part.progress, progress.playedFrames > 0 else { return }
        let words = part.text.words
        let played = part.sound.seconds(of: progress.playedFrames)
        let received = part.sound.seconds(of: progress.receivedFrames)
        guard played > 0 || part.finished else { return }
        let all = words.reduce(0) { $0 + $1.weight }
        var said = all
        if !part.finished {
            let share = played / max(received, 0.001)
            if progress.allReceived, part.textDone {
                said = all * share
                // A voice keeps its pace, so this reply's times the start of the next.
                if received > 1 { pace = min(30, max(8, all / received)) }
            } else {
                // Words come ahead of their sound, so no more of them than of it has been said.
                said = min(played * pace, all * share)
            }
        }
        var heard = 0, start = 0.0
        while heard < part.known {
            // The word after a pause waits for the sound that follows the pause.
            let pause = heard > 0 && words[heard - 1].ending != .word ? Self.afterPause : 0
            guard start + pause < said else { break }
            start += words[heard].weight
            heard += 1
        }
        // A better estimate never takes words back.
        parts[index].heard = max(parts[index].heard, heard)
        // A reply that ended earlier does not return when the rest of its text comes.
        if let speech, speech.position != part.position,
           let shown = parts.firstIndex(where: { $0.position == speech.position }), shown > index { return }
        guard parts[index].heard > 0 else { return }
        speech = Speech(
            position: part.position, text: part.text, known: part.known,
            heard: min(parts[index].heard, part.known))
    }
}

/// How much of a part's audio is sound, slice by slice, rather than the silence between sentences.
struct CaptionSound {
    /// 20 ms, the player's own step.
    private static let slice = 480
    /// About 40 dB below full scale.
    private static let quiet = 330.0

    private var pending: [Int16] = []
    /// The slices with sound up to the end of each slice.
    private var sounding: [Int] = []

    mutating func append(_ samples: Data) {
        pending += samples.withUnsafeBytes { raw in
            (0..<raw.count / 2).map { Int16(littleEndian: raw.loadUnaligned(fromByteOffset: $0 * 2, as: Int16.self)) }
        }
        var start = 0
        while pending.count - start >= Self.slice {
            let energy = pending[start..<start + Self.slice].reduce(0.0) { $0 + Double($1) * Double($1) }
            let loud = (energy / Double(Self.slice)).squareRoot() > Self.quiet
            sounding.append((sounding.last ?? 0) + (loud ? 1 : 0))
            start += Self.slice
        }
        pending.removeFirst(start)
    }

    /// Seconds of sound in the first `frames`.
    func seconds(of frames: Int) -> Double {
        let slices = min(frames / Self.slice, sounding.count)
        return slices == 0 ? 0 : Double(sounding[slices - 1] * Self.slice) / Voice.sampleRate
    }
}

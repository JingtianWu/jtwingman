import Foundation

/// Which drawings show, and how far each is drawn, from what the player has played. A beat is
/// drawn only once its own sentence sounds, and follows that sentence's audio; before all of a
/// sentence's audio has arrived, its length is estimated from its words.
struct SketchTimeline {
    struct Beat: Equatable {
        let content: SketchBeat
        fileprivate(set) var started = false
        /// How much of the sentence has been heard, 0 to 1; never goes back.
        fileprivate(set) var progress = 0.0
        /// How long the sentence is, as far as is known.
        fileprivate(set) var seconds: Double
    }

    private struct Board {
        let id: String
        let title: String
        let continues: Bool
        var beats: [Beat]
    }

    /// Drawing spreads over this much of a sentence, so it is complete when the sentence ends.
    static let drawingShare = 0.92
    /// Speech's pace for the estimate, in characters each second.
    private static let charactersPerSecond = 15.0
    /// The longest the clock runs ahead of the player's last report.
    private static let longestCarry = 0.1

    private(set) var title = ""
    /// The beats on the display, in order, those of continued sketches included.
    private(set) var beats: [Beat] = []
    private var current: String?
    /// A sketch whose first sentence has not sounded yet: what is on the display stays until then.
    private var next: Board?
    /// Sketches the user stopped: their later beats are ignored.
    private var stopped: Set<String> = []
    private var lastReport: (beat: Int, progress: Double, at: TimeInterval)?

    /// Sentences of a sketch that has not sounded yet, so what they need can be made ready.
    var upcoming: [SketchBeat] { next?.beats.map(\.content) ?? [] }
    var upcomingContinues: Bool { next?.continues ?? false }

    var isShown: Bool { current != nil }
    /// A sentence of the sketch has sounded and not ended, so its drawing goes on.
    var isDrawing: Bool { !isStopped && beats.contains { $0.started && $0.progress < 1 } }

    /// The current sketch has sentences left, sounding or still to come.
    var isTelling: Bool {
        guard let current, !isStopped, let last = beats.last(where: { $0.content.sketchId == current }) else { return next != nil }
        return last.content.index + 1 < last.content.count || last.progress < 1
    }

    mutating func add(_ beat: SketchBeat) {
        guard !stopped.contains(beat.sketchId) else { return }
        let fresh = Beat(content: beat, seconds: Self.estimate(beat.text))
        if beat.sketchId == current {
            beats.append(fresh)
        } else if next?.id == beat.sketchId {
            next?.beats.append(fresh)
        } else {
            next = Board(id: beat.sketchId, title: beat.title, continues: beat.continues, beats: [fresh])
        }
    }

    /// The player played more of a reply; true when the reply speaks a beat.
    @discardableResult
    mutating func played(_ report: RealtimePlaybackProgress, at now: TimeInterval) -> Bool {
        let replyId = report.position.replyId
        if next?.beats.contains(where: { $0.content.replyId == replyId }) == true { showNext() }
        guard let index = beats.firstIndex(where: { $0.content.replyId == replyId }),
              report.playedFrames > 0
        else { return false }
        // A sentence that never sounded leaves no gap in its sketch's drawing.
        let sketch = beats[index].content.sketchId
        for earlier in beats.indices.prefix(index) where beats[earlier].content.sketchId == sketch {
            beats[earlier].started = true
            beats[earlier].progress = 1
        }
        let played = Double(report.playedFrames) / Voice.sampleRate
        let received = Double(report.receivedFrames) / Voice.sampleRate
        beats[index].started = true
        beats[index].seconds = report.allReceived
            ? received : max(received, Self.estimate(beats[index].content.text))
        beats[index].progress = report.allReceived && report.playedFrames >= report.receivedFrames
            ? 1 : max(beats[index].progress, min(1, played / max(beats[index].seconds, 0.001)))
        lastReport = (index, beats[index].progress, now)
        return true
    }

    /// How far a beat is drawn now: the player's last report, carried on by the clock until the next.
    func progress(of index: Int, at now: TimeInterval) -> Double {
        let beat = beats[index]
        guard beat.started else { return 0 }
        guard beat.progress < 1, let lastReport, lastReport.beat == index else { return beat.progress }
        let carried = min(max(0, now - lastReport.at), Self.longestCarry) / max(beat.seconds, 0.001)
        return min(1, beat.progress + carried)
    }

    /// Speech stopped: drawing stops where it is, and what was still to come never shows. What is
    /// drawn stays, so a follow-up can continue it.
    mutating func stop(at now: TimeInterval) {
        if let next { stopped.insert(next.id) }
        next = nil
        guard let current else { return }
        guard stopped.insert(current).inserted else { return }
        for index in beats.indices { beats[index].progress = progress(of: index, at: now) }
        beats.removeAll { !$0.started }
        lastReport = nil
    }

    /// Whether the current sketch was stopped while a sentence sounded.
    var isStopped: Bool { current.map(stopped.contains) ?? false }

    mutating func dismiss() {
        if let current { stopped.insert(current) }
        if let next { stopped.insert(next.id) }
        current = nil
        next = nil
        beats = []
        lastReport = nil
    }

    private mutating func showNext() {
        guard let board = next else { return }
        next = nil
        if !(board.continues && current != nil) { beats = [] }
        current = board.id
        title = board.title
        beats += board.beats
        lastReport = nil
    }

    private static func estimate(_ text: String) -> Double {
        max(1, Double(text.count) / charactersPerSecond)
    }
}

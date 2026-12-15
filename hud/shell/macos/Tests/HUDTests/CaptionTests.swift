import AppKit
import XCTest
@testable import HUD

/// Captions show JT's words as they are heard: never before, never after JT was interrupted, and
/// in phrases that fit, whatever the language.
@MainActor
final class CaptionTests: XCTestCase {
    private func position(_ reply: String) -> RealtimeAudioPosition {
        RealtimeAudioPosition(replyId: reply, itemId: "\(reply)-item", part: 0)
    }

    private func sound(_ seconds: Double, level: Int16 = 8000) -> Data {
        let samples = (0..<Int(seconds * Voice.sampleRate)).map { $0.isMultiple(of: 2) ? level : -level }
        return samples.withUnsafeBytes { Data($0) }
    }

    private func report(_ reply: String, _ played: Double, of received: Double, all: Bool = true) -> RealtimePlaybackProgress {
        RealtimePlaybackProgress(
            position: position(reply), playedFrames: Int(played * Voice.sampleRate),
            receivedFrames: Int(received * Voice.sampleRate), allReceived: all)
    }

    private func heard(_ timeline: CaptionTimeline) -> String {
        timeline.speech.map { $0.text.string(0..<$0.heard) } ?? ""
    }

    // MARK: Words

    func testWordsShowOnlyOnceTheirSoundHasPlayed() {
        var timeline = CaptionTimeline()
        timeline.audioStarted(position("a"))
        timeline.transcript("One two three four.", final: true)
        timeline.audio(sound(4), at: position("a"))
        XCTAssertEqual(heard(timeline), "")

        timeline.played(report("a", 0.02, of: 4))
        XCTAssertEqual(heard(timeline), "One")
        timeline.played(report("a", 2, of: 4))
        XCTAssertEqual(heard(timeline), "One two three")
        timeline.played(report("a", 4, of: 4))
        XCTAssertEqual(heard(timeline), "One two three four.")
        XCTAssertFalse(timeline.isSpeaking)
    }

    func testSilenceHoldsTheNextSentenceBack() {
        var timeline = CaptionTimeline()
        timeline.audio(sound(1) + sound(2, level: 0) + sound(1), at: position("a"))
        timeline.transcript("First words. Other words.", final: true)
        timeline.played(report("a", 2.9, of: 4))
        XCTAssertEqual(heard(timeline), "First words.")
        timeline.played(report("a", 3.3, of: 4))
        XCTAssertEqual(heard(timeline), "First words. Other")
    }

    /// OpenAI Realtime sends a reply's words ahead of its audio, a piece at a time.
    func testWordsThatArriveEarlyWaitForTheirSoundThroughAStall() {
        var timeline = CaptionTimeline()
        timeline.audioStarted(position("a"))
        for piece in ["I moved", " the meet", "ing to three", " and told", " everyone about", " it."] {
            timeline.transcript(piece, final: false)
        }
        timeline.audio(sound(0.5), at: position("a"))
        timeline.played(report("a", 0.5, of: 0.5, all: false))
        // All the audio there is has played, and most of the words are still to be said.
        let stalled = heard(timeline)
        XCTAssertTrue("I moved the".hasPrefix(stalled) && !stalled.isEmpty, stalled)
        XCTAssertTrue(timeline.isSpeaking)

        timeline.transcript("I moved the meeting to three and told everyone about it.", final: true)
        timeline.replyEnded("a")
        XCTAssertEqual(heard(timeline), stalled)

        timeline.audio(sound(3), at: position("a"))
        timeline.played(report("a", 3.5, of: 3.5))
        XCTAssertEqual(heard(timeline), "I moved the meeting to three and told everyone about it.")
    }

    /// Qwen's answers from slow thinking come whole: all of the audio, then the words, then the end.
    func testWordsThatArriveAfterTheirAudioFollowTheSameSound() {
        var timeline = CaptionTimeline()
        timeline.audioStarted(position("q"))
        timeline.audio(sound(4), at: position("q"))
        timeline.played(report("q", 0.02, of: 4))
        XCTAssertNil(timeline.speech)
        timeline.transcript("我已经把会议改到了下午三点。", final: true)
        timeline.replyEnded("q")
        XCTAssertEqual(heard(timeline), "我")
        timeline.played(report("q", 2, of: 4))
        let half = heard(timeline)
        XCTAssertTrue("我已经把会议改到".hasPrefix(half) && half.count >= 6, half)
        timeline.played(report("q", 4, of: 4))
        XCTAssertEqual(heard(timeline), "我已经把会议改到了下午三点。")
    }

    func testAWordStillArrivingIsNotShownInPieces() {
        var timeline = CaptionTimeline()
        timeline.audioStarted(position("a"))
        timeline.transcript("It is for", final: false)
        timeline.audio(sound(3), at: position("a"))
        timeline.played(report("a", 3, of: 3, all: false))
        XCTAssertEqual(heard(timeline), "It is")
        timeline.transcript("ty.", final: false)
        timeline.replyEnded("a")
        XCTAssertEqual(heard(timeline), "It is forty.")
    }

    func testTwoRepliesInARowEachShowTheirOwnWords() {
        var timeline = CaptionTimeline()
        for (reply, words) in [("a", "First reply."), ("b", "Second reply.")] {
            timeline.audioStarted(position(reply))
            timeline.audio(sound(1), at: position(reply))
            timeline.transcript(words, final: true)
            timeline.replyEnded(reply)
        }
        timeline.played(report("a", 1, of: 1))
        XCTAssertEqual(heard(timeline), "First reply.")
        timeline.played(report("b", 0.02, of: 1))
        XCTAssertEqual(heard(timeline), "Second")
        XCTAssertEqual(timeline.speech?.position, position("b"))
    }

    func testAReplyWithoutAudioIsNotCaptioned() {
        var timeline = CaptionTimeline()
        timeline.transcript("Only written.", final: true)
        timeline.replyEnded("text")
        timeline.audioStarted(position("a"))
        timeline.audio(sound(1), at: position("a"))
        timeline.transcript("Said.", final: true)
        timeline.played(report("a", 1, of: 1))
        XCTAssertEqual(heard(timeline), "Said.")
    }

    func testACancelledReplyShowsNoMoreWords() {
        var timeline = CaptionTimeline()
        timeline.audio(sound(1), at: position("a"))
        timeline.transcript("These words were cut off here.", final: false)
        timeline.played(report("a", 0.5, of: 1, all: false))
        let before = heard(timeline)
        timeline.replyEnded("a", cancelled: true)
        timeline.played(report("a", 1, of: 1))
        XCTAssertEqual(heard(timeline), before)
    }

    // MARK: Language

    func testWordsAreTakenFromTheLanguageNotTheSpaces() {
        let english = CaptionText("Forty-eight  tests\npass, \"really\" (3.5 s).")
        XCTAssertEqual(
            english.words.indices.map { english.string($0..<$0 + 1) },
            ["Forty-eight", "tests", "pass,", "\"really\"", "(3.5", "s)."])
        XCTAssertEqual(english.words.map(\.ending), [.word, .word, .clause, .word, .word, .sentence])

        let chinese = CaptionText("会议改到了下午三点，我告诉了Maya。好的")
        let words = chinese.words.indices.map { chinese.string($0..<$0 + 1) }
        XCTAssertEqual(words.joined(), "会议改到了下午三点，我告诉了Maya。好的")
        XCTAssertGreaterThan(words.count, 6)
        XCTAssertTrue(words.contains("Maya。"), "\(words)")
        XCTAssertEqual(chinese.words.map(\.ending).filter { $0 != .word }, [.clause, .sentence])
    }

    /// Every phrase a whole text goes through, in a room of `room` characters.
    private func phrases(_ words: String, room: Int) -> [String] {
        let text = CaptionText(words)
        var phrase = CaptionPhrase()
        var shown: [String] = []
        for heard in 1...text.words.count {
            let caption = phrase.caption(text, known: text.words.count, heard: heard) { $0.count <= room }
            guard let caption else { continue }
            if let last = shown.last, caption.hasPrefix(last) { shown[shown.count - 1] = caption } else { shown.append(caption) }
        }
        return shown
    }

    func testLongEnglishMovesOnAtSentencesThenCommasThenWords() {
        XCTAssertEqual(
            phrases("The tests pass. I also looked at the old report, and it needs a new title.", room: 40),
            ["The tests pass.", "I also looked at the old report,", "and it needs a new title."])
        // The last word is not left alone.
        XCTAssertEqual(
            phrases("one two three four five six seven eight nine", room: 40),
            ["one two three four five", "six seven eight nine"])
    }

    func testLongChineseMovesOnAtItsOwnPunctuationAndNeverInsideAWord() {
        XCTAssertEqual(
            phrases("代码改好了，测试也都通过了。接下来我会更新文档，然后告诉你结果。", room: 16),
            ["代码改好了，测试也都通过了。", "接下来我会更新文档，", "然后告诉你结果。"])
        let long = phrases("我们明天下午三点在会议室讨论这个项目的设计方案和时间安排", room: 16)
        XCTAssertGreaterThan(long.count, 1)
        XCTAssertTrue(long.allSatisfy { $0.count <= 16 })
        XCTAssertEqual(long.joined(), "我们明天下午三点在会议室讨论这个项目的设计方案和时间安排")
    }

    func testACaptionOfRealTextKeepsToItsLines() throws {
        let place = try XCTUnwrap(CaptionPlace.find(in: CGRect(x: 0, y: 0, width: 1512, height: 850), avoiding: []))
        XCTAssertEqual(place.frame.width, CaptionPlace.widest)
        let one = try XCTUnwrap(CaptionStyle.size("Done.", in: place))
        XCTAssertEqual(one.height, CaptionStyle.height(lines: 1))
        XCTAssertEqual(CaptionStyle.size(String(repeating: "字", count: 50), in: place)?.height, CaptionStyle.height(lines: 2))
        XCTAssertNil(CaptionStyle.size(String(repeating: "字", count: 100), in: place))
        XCTAssertEqual(CaptionStyle.size("הפגישה עברה לשלוש.", in: place)?.height, CaptionStyle.height(lines: 1))
    }

    // MARK: Place

    func testACaptionKeepsOffWhatJTShows() throws {
        let area = CGRect(x: 0, y: 100, width: 1512, height: 849)
        let alone = try XCTUnwrap(CaptionPlace.find(in: area, avoiding: []))
        XCTAssertEqual(alone.frame.midX, area.midX)
        XCTAssertEqual(alone.frame.minY, area.minY + 24)

        func isFree(_ place: CaptionPlace, of taken: [CGRect]) -> Bool {
            area.contains(place.frame) && !taken.contains { $0.intersects(place.frame) }
        }
        // The open HUD's two panels leave the middle.
        let panels = [
            CGRect(x: 12, y: 112, width: 440, height: 825), CGRect(x: 1060, y: 112, width: 440, height: 825),
        ]
        let between = try XCTUnwrap(CaptionPlace.find(in: area, avoiding: panels))
        XCTAssertTrue(isFree(between, of: panels))
        XCTAssertLessThan(between.frame.width, CaptionPlace.widest)
        XCTAssertEqual(between.frame.midX, area.midX)

        // A drawing, with the HUD collapsed and open.
        for blocks in [[SketchOverlay.frame(in: area)], panels + [SketchOverlay.frame(in: area.insetBy(dx: 452, dy: 0))]] {
            let place = try XCTUnwrap(CaptionPlace.find(in: area, avoiding: blocks))
            XCTAssertTrue(isFree(place, of: blocks), "\(place)")
        }

        // Something at the bottom lifts it.
        let mailbox = CGRect(x: 400, y: 100, width: 800, height: 300)
        XCTAssertGreaterThanOrEqual(try XCTUnwrap(CaptionPlace.find(in: area, avoiding: [mailbox])).frame.minY, mailbox.maxY)
        XCTAssertNil(CaptionPlace.find(in: area, avoiding: [area]))
    }

    // MARK: On the display

    /// The overlay behind JT's real player, with a device that plays when told to.
    @MainActor
    private final class Rig {
        var buffers: [() -> Void] = []
        let overlay: CaptionOverlay
        private(set) var player: RealtimePCMPlayer!

        init(isOn: Bool = true) throws {
            let screen = try XCTUnwrap(NSScreen.screens.first)
            overlay = CaptionOverlay(
                isOn: isOn, panelType: OffScreenPanel.self, reducesMotion: { true },
                area: { (screen, NSRect(x: 0, y: 0, width: 1512, height: 850)) })
            player = RealtimePCMPlayer(
                prepare: { _ in }, schedule: { [unowned self] _, done in self.buffers.append(done) },
                stop: {}, reconnect: {}, isRunning: { true })
            player.onProgress = { [overlay] in overlay.played($0) }
            player.onStopped = { [overlay] in overlay.stop() }
        }

        func play(_ count: Int) async throws {
            for _ in 0..<min(count, buffers.count) { buffers.removeFirst()() }
            try await Task.sleep(nanoseconds: 20_000_000)
        }
    }

    private func say(_ words: String, as reply: String, seconds: Double, to rig: Rig) {
        rig.player.started(position(reply))
        rig.overlay.audioStarted(position(reply))
        rig.overlay.receive("transcript", ["role": "assistant", "text": words, "final": true])
        rig.overlay.audio(sound(seconds), at: position(reply))
        rig.player.append(sound(seconds), at: position(reply))
        rig.player.audioDone(position(reply))
        rig.overlay.receive("replyDone", ["replyId": reply, "awaitsToolResult": false])
    }

    func testInterruptingJTRemovesTheCaptionAtOnceAndItsWordsNeverReturn() async throws {
        let rig = try Rig()
        // The user's own words are not captioned.
        rig.overlay.receive("transcript", ["role": "user", "text": "Is it done?", "final": true])
        say("Yes, and the tests pass too.", as: "a", seconds: 2, to: rig)
        XCTAssertNil(rig.overlay.text)
        try await rig.play(20)
        let shown = try XCTUnwrap(rig.overlay.text)
        XCTAssertTrue("Yes, and the".hasPrefix(shown), shown)

        rig.player.interrupt()
        XCTAssertNil(rig.overlay.text)
        try await rig.play(100)
        rig.overlay.receive("transcript", ["role": "assistant", "text": " Never said.", "final": false])
        XCTAssertNil(rig.overlay.text)

        rig.buffers = []
        rig.overlay.receive("replyCancelled", ["replyId": "a"])
        say("A new reply.", as: "b", seconds: 1, to: rig)
        try await rig.play(50)
        XCTAssertEqual(rig.overlay.text, "A new reply.")
    }

    /// Each sentence of an explanation is a reply of its own, announced by its beat.
    func testADrawnExplanationsSentencesFollowOneAnother() async throws {
        let rig = try Rig()
        for (index, sentence) in ["An orbit is a fall.", "It never ends."].enumerated() {
            rig.overlay.receive("sketchBeat", ["beat": ["replyId": "s\(index)", "text": sentence]])
            say(sentence, as: "s\(index)", seconds: 1, to: rig)
        }
        try await rig.play(50)
        XCTAssertEqual(rig.overlay.text, "An orbit is a fall.")
        try await rig.play(1)
        XCTAssertEqual(rig.overlay.text, "It")
        try await rig.play(49)
        XCTAssertEqual(rig.overlay.text, "It never ends.")
    }

    func testTheCaptionLingersThenGoesAndDoesNotReturnForLateText() async throws {
        let rig = try Rig()
        say("Done.", as: "a", seconds: 0.2, to: rig)
        try await rig.play(10)
        try await Task.sleep(nanoseconds: 2_000_000_000)
        XCTAssertEqual(rig.overlay.text, "Done.")
        try await Task.sleep(nanoseconds: 900_000_000)
        XCTAssertNil(rig.overlay.text)
        rig.overlay.receive("replyDone", ["replyId": "a"])
        XCTAssertNil(rig.overlay.text)
    }

    func testCaptionsTurnedOffShowNothingAndComeBackMidReply() async throws {
        let rig = try Rig(isOn: false)
        say("One two three four.", as: "a", seconds: 2, to: rig)
        try await rig.play(20)
        XCTAssertNil(rig.overlay.text)
        rig.overlay.isOn = true
        try await rig.play(40)
        XCTAssertEqual(rig.overlay.text?.hasPrefix("One two"), true)
        rig.overlay.isOn = false
        XCTAssertNil(rig.overlay.text)

        // What was said while captions were off stays away once they are on again.
        try await rig.play(40)
        rig.overlay.isOn = true
        rig.overlay.receive("transcript", ["role": "assistant", "text": "Next", "final": false])
        XCTAssertNil(rig.overlay.text)
    }

    func testACaptionMovesOutOfTheWayAndBack() async throws {
        let rig = try Rig()
        var taken: [NSRect] = []
        rig.overlay.occupied = { $1(taken) }
        say("One two three four five six.", as: "a", seconds: 2, to: rig)
        try await rig.play(10)
        let usual = rig.overlay.frame
        let board = NSRect(x: 300, y: 0, width: 900, height: 400)
        taken = [board]
        try await Task.sleep(nanoseconds: 450_000_000)
        XCTAssertFalse(try XCTUnwrap(rig.overlay.frame).intersects(board))
        taken = []
        try await Task.sleep(nanoseconds: 450_000_000)
        XCTAssertEqual(rig.overlay.frame, usual)
        // With no room at all it waits, and it is not left behind when the reply ends.
        taken = [NSRect(x: 0, y: 0, width: 1512, height: 850)]
        try await Task.sleep(nanoseconds: 450_000_000)
        XCTAssertNil(rig.overlay.frame)
        try await rig.play(90)
        try await Task.sleep(nanoseconds: 2_900_000_000)
        taken = []
        try await Task.sleep(nanoseconds: 450_000_000)
        XCTAssertNil(rig.overlay.frame)
    }
}

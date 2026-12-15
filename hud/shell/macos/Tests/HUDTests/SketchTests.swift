import AppKit
import XCTest
@testable import HUD

/// What JT draws follows the sentence being heard: never ahead of it, and no further once it stops.
@MainActor
final class SketchTests: XCTestCase {
    private func beat(
        _ index: Int, of count: Int = 2, sketch: String = "a", continues: Bool = false, text: String = "A short sentence."
    ) throws -> SketchBeat {
        let json: [String: Any] = [
            "sketchId": sketch, "title": sketch, "continues": continues, "index": index, "count": count,
            "replyId": "\(sketch)\(index)", "text": text,
            "marks": [
                ["shape": "block", "tone": "main", "bold": false, "dashed": false, "x": 100, "y": 100, "w": 200,
                 "h": 100, "text": "one", "filled": true],
                ["shape": "hologram", "tone": "main", "bold": false, "dashed": false],
            ],
        ]
        return try JSONDecoder().decode(SketchBeat.self, from: JSONSerialization.data(withJSONObject: json))
    }

    private func position(_ reply: String) -> RealtimeAudioPosition {
        RealtimeAudioPosition(replyId: reply, itemId: "speech", part: 0)
    }

    private func report(_ reply: String, played: Double, of received: Double, all: Bool = true) -> RealtimePlaybackProgress {
        RealtimePlaybackProgress(
            position: position(reply), playedFrames: Int(played * Voice.sampleRate),
            receivedFrames: Int(received * Voice.sampleRate), allReceived: all)
    }

    func testAMarkTheShellDoesNotKnowIsLeftOut() throws {
        XCTAssertEqual(try beat(0).marks.map(\.shape), [
            .block(CGRect(x: 100, y: 100, width: 200, height: 100), text: "one", filled: true),
        ])
    }

    func testNothingIsDrawnBeforeItsOwnSentenceSounds() throws {
        var timeline = SketchTimeline()
        timeline.add(try beat(0))
        timeline.add(try beat(1))
        XCTAssertFalse(timeline.isShown)
        // Another reply's audio, such as the words before JT thinks, draws nothing.
        XCTAssertFalse(timeline.played(report("preamble", played: 1, of: 1), at: 0))
        XCTAssertFalse(timeline.isShown)

        timeline.played(report("a0", played: 1, of: 2), at: 10)
        XCTAssertTrue(timeline.isShown)
        XCTAssertEqual(timeline.progress(of: 0, at: 10), 0.5, accuracy: 0.001)
        XCTAssertEqual(timeline.progress(of: 1, at: 10), 0)
        // The first sentence's end alone does not start the second's drawing.
        timeline.played(report("a0", played: 2, of: 2), at: 11)
        XCTAssertEqual(timeline.progress(of: 0, at: 11), 1)
        XCTAssertEqual(timeline.progress(of: 1, at: 15), 0)
    }

    func testDrawingWaitsWhileTheAudioStalls() throws {
        var timeline = SketchTimeline()
        timeline.add(try beat(0))
        timeline.played(report("a0", played: 1, of: 4), at: 10)
        let soon = timeline.progress(of: 0, at: 10.05)
        XCTAssertGreaterThan(soon, 0.25)
        // The clock carries the pen between two reports, not through a gap in the audio.
        XCTAssertEqual(timeline.progress(of: 0, at: 30), 0.275, accuracy: 0.001)
    }

    func testUntilTheAudioHasAllArrivedItsLengthIsEstimatedFromTheWords() throws {
        var timeline = SketchTimeline()
        // 60 characters: about four seconds.
        timeline.add(try beat(0, text: String(repeating: "a", count: 60)))
        timeline.played(report("a0", played: 1, of: 1, all: false), at: 0)
        XCTAssertEqual(timeline.progress(of: 0, at: 0), 0.25, accuracy: 0.001)
        // The sentence turns out longer: the drawing never goes back.
        timeline.played(report("a0", played: 1.1, of: 8), at: 0.1)
        XCTAssertEqual(timeline.progress(of: 0, at: 0.1), 0.25, accuracy: 0.001)
    }

    func testStoppingLeavesWhatIsDrawnAndDropsTheRest() throws {
        var timeline = SketchTimeline()
        timeline.add(try beat(0))
        timeline.add(try beat(1))
        timeline.played(report("a0", played: 1, of: 2), at: 0)
        timeline.stop(at: 0)
        XCTAssertTrue(timeline.isShown)
        XCTAssertFalse(timeline.isDrawing)
        XCTAssertEqual(timeline.beats.map(\.content.index), [0])
        XCTAssertEqual(timeline.progress(of: 0, at: 60), 0.5, accuracy: 0.001)
        // A sentence the backend had already sent does not bring the sketch back.
        timeline.add(try beat(1))
        XCTAssertEqual(timeline.beats.count, 1)
    }

    func testANewSketchReplacesTheDrawingAndAFollowUpAddsToIt() throws {
        var timeline = SketchTimeline()
        timeline.add(try beat(0, of: 1))
        timeline.played(report("a0", played: 1, of: 1), at: 0)

        timeline.add(try beat(0, of: 1, sketch: "b", continues: true))
        timeline.played(report("b0", played: 1, of: 1), at: 5)
        XCTAssertEqual(timeline.beats.map(\.content.sketchId), ["a", "b"])

        timeline.add(try beat(0, of: 1, sketch: "c"))
        // The old drawing stays until the new one's first sentence sounds.
        XCTAssertEqual(timeline.beats.count, 2)
        timeline.played(report("c0", played: 0.5, of: 1), at: 9)
        XCTAssertEqual(timeline.beats.map(\.content.sketchId), ["c"])
    }

    func testMarksFollowOneAnotherAcrossTheSentence() {
        let early = SketchBoard.shares(of: [0.5, 0.5], at: 0.1, sentence: 4)
        XCTAssertGreaterThan(early[0], 0)
        XCTAssertEqual(early[1], 0)
        XCTAssertEqual(SketchBoard.shares(of: [0.5, 0.5], at: SketchTimeline.drawingShare, sentence: 4), [1, 1])
    }

    func testTheSameMarkWobblesTheSameWayEachTime() {
        func line() -> [CGPoint] {
            var pen = SketchPen(seed: 7)
            return pen.straight(.zero, CGPoint(x: 400, y: 0))
        }
        XCTAssertEqual(line(), line())
        XCTAssertTrue(line().contains { abs($0.y) > 0.05 })
        XCTAssertTrue(line().allSatisfy { abs($0.y) < 5 })
    }

    /// Through the real player: its audio draws, and stopping it stops the pen.
    func testThePlayersAudioDrivesTheOverlayAndStoppingItStopsTheDrawing() async throws {
        var completions: [() -> Void] = []
        let player = RealtimePCMPlayer(
            prepare: { _ in }, schedule: { _, done in completions.append(done) }, stop: {}, reconnect: {},
            isRunning: { true })
        let overlay = SketchOverlay(panelType: OffScreenPanel.self)
        player.onProgress = { overlay.played($0) }
        player.onStopped = { overlay.stop() }

        overlay.add(try beat(0))
        player.append(Data(count: 9600), at: position("a0"))
        player.audioDone(position("a0"))
        XCTAssertFalse(overlay.isShown)
        completions[0]()
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertTrue(overlay.isShown)
        XCTAssertTrue(overlay.isDrawing)

        player.interrupt()
        XCTAssertTrue(overlay.isShown)
        XCTAssertFalse(overlay.isDrawing)
        overlay.dismiss()
        XCTAssertFalse(overlay.isShown)
    }

    func testTheBoardFitsItsAreaAndLeavesRoomAround() {
        for area in [NSRect(x: 0, y: 0, width: 1512, height: 900), NSRect(x: 100, y: 50, width: 600, height: 900)] {
            let frame = SketchOverlay.frame(in: area)
            XCTAssertTrue(area.contains(frame), "\(frame)")
            XCTAssertGreaterThan(frame.width, 500)
        }
    }
}

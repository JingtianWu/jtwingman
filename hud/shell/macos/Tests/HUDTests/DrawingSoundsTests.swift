import AVFoundation
import XCTest
@testable import HUD

/// Drawing is heard only while something is drawn, quietly, and never twice the same way.
@MainActor
final class DrawingSoundsTests: XCTestCase {
    private func beat(_ marks: String) throws -> SketchBeat {
        try JSONDecoder().decode(SketchBeat.self, from: Data("""
        {"sketchId": "a", "title": "t", "continues": false, "index": 0, "count": 1, "replyId": "a0",
         "text": "A short sentence.", "marks": [\(marks)]}
        """.utf8))
    }

    private func report(_ played: Double, of received: Double) -> RealtimePlaybackProgress {
        RealtimePlaybackProgress(
            position: RealtimeAudioPosition(replyId: "a0", itemId: "speech", part: 0),
            playedFrames: Int(played * Voice.sampleRate), receivedFrames: Int(received * Voice.sampleRate), allReceived: true)
    }

    private let block = """
    {"shape": "block", "tone": "main", "bold": false, "dashed": false, "x": 100, "y": 100, "w": 900, "h": 500,
     "text": null, "filled": false}
    """
    private let model = """
    {"shape": "model", "tone": "main", "bold": false, "dashed": false, "id": "m", "x": 100, "y": 100, "w": 800, "h": 600,
     "view": {"turn": 25, "tilt": 16, "zoom": 1, "look": null, "light": null},
     "parts": [{"id": "a", "parent": null, "axis": "y", "at": [0, 0, 0], "turn": [0, 0, 0], "material": "dark", "tint": null,
       "copies": null, "motions": [], "cut": 0, "label": null, "solid": "ball", "size": [1, 1, 1], "hollow": 0}]}
    """

    func testThePenSoundsOnlyWhileItsLineGrows() throws {
        let board = SketchBoard()
        var timeline = SketchTimeline()
        timeline.add(try beat(block))
        board.update(timeline, at: 0)
        XCTAssertEqual(board.cue, DrawingCue(), "nothing has sounded")

        timeline.played(report(0.2, of: 4), at: 1)
        board.update(timeline, at: 1)
        XCTAssertGreaterThan(board.cue.pen, 0)
        // The audio stalls: the pen is still.
        board.update(timeline, at: 3)
        board.update(timeline, at: 3.1)
        XCTAssertEqual(board.cue.pen, 0)

        timeline.played(report(0.4, of: 4), at: 4)
        board.update(timeline, at: 4)
        XCTAssertGreaterThan(board.cue.pen, 0)
        timeline.stop(at: 4)
        board.update(timeline, at: 4.02)
        XCTAssertEqual(board.cue, DrawingCue(), "stopped")
    }

    func testAPartIsHeardOnceAsItLands() throws {
        let board = SketchBoard()
        var timeline = SketchTimeline()
        timeline.add(try beat(model))
        board.solids.follow(timeline)
        var landings = 0
        for step in 1...40 {
            timeline.played(report(Double(step) / 10, of: 4), at: Double(step) / 10)
            board.update(timeline, at: Double(step) / 10)
            landings += board.cue.landings.count
        }
        XCTAssertEqual(landings, 1)
    }

    func testRepeatsDifferAndFewSoundAtOnce() {
        var player = DrawingSoundPlayer()
        var knocks: [DrawingSoundPlayer.Knock] = []
        for step in 0..<60 {
            knocks += player.next(DrawingCue(landings: [0.5, 0.5, 0.5]), at: Double(step) / 60).knocks
        }
        XCTAssertLessThanOrEqual(knocks.count, Int(1 / DrawingSounds.spacing) + 1)
        XCTAssertFalse(zip(knocks, knocks.dropFirst()).contains { $0.pitch == $1.pitch })
        XCTAssertGreaterThan(Set(knocks.map(\.level)).count, 3)
    }

    /// Speech averages about 0.1 at JT's player; the pen and four knocks together stay far below.
    func testTheSoundsStayWellBelowSpeech() {
        func average(_ samples: [Float]) -> Float { (samples.reduce(0) { $0 + $1 * $1 } / Float(samples.count)).squareRoot() }
        let paper = DrawingTone.paper(rate: 24_000)
        XCTAssertLessThan(average(paper), 0.02)
        XCTAssertGreaterThan(average(paper), 0.004)
        for index in DrawingTone.pitches.indices {
            let knock = DrawingTone.knock(index, rate: 24_000)
            XCTAssertLessThan(average(knock), 0.025)
            XCTAssertLessThan(4 * (knock.map(abs).max() ?? 1), 0.3)
            XCTAssertLessThan(abs(knock.first ?? 1), 0.001, "no click at the start")
            XCTAssertLessThan(abs(knock.last ?? 1), 0.002, "nor at the end")
        }
        let joint = abs((paper.first ?? 1) - (paper.last ?? 0))
        XCTAssertLessThan(joint, 0.02)
    }

    /// On a real engine, drawn by hand so that nothing plays: they sound only between the voice's
    /// start and its stop, and only while the setting is on.
    func testTheyPlayOnTheVoicesEngineAndStopWithIt() throws {
        let engine = AVAudioEngine(), sounds = DrawingSounds()
        try engine.enableManualRenderingMode(.offline, format: DrawingSounds.format, maximumFrameCount: 4096)
        sounds.attach(to: engine)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: engine.manualRenderingFormat, frameCapacity: 800))
        var now = 0.0
        func loudest(_ pictures: Int, _ cue: DrawingCue) throws -> Float {
            var peak: Float = 0
            for _ in 0..<pictures {
                sounds.play(cue, at: now)
                now += 1.0 / 60
                XCTAssertEqual(try engine.renderOffline(800, to: buffer), .success)
                let data = try XCTUnwrap(buffer.floatChannelData?[0])
                peak = max(peak, (0..<Int(buffer.frameLength)).map { abs(data[$0]) }.max() ?? 0)
            }
            return peak
        }
        let drawing = DrawingCue(pen: 1, landings: [0.4])
        try engine.start()
        XCTAssertEqual(try loudest(10, drawing), 0, "JT is not speaking")
        sounds.voiceStarted()
        XCTAssertGreaterThan(try loudest(20, drawing), 0.01)
        sounds.voiceStopped()
        XCTAssertEqual(try loudest(10, drawing), 0, "stopped with the voice")
        sounds.isOn = false
        sounds.voiceStarted()
        XCTAssertEqual(try loudest(10, drawing), 0, "turned off")
        sounds.isOn = true
        XCTAssertGreaterThan(try loudest(20, drawing), 0.01)
        engine.stop()
    }
}

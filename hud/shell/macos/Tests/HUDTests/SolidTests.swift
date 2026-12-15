import AppKit
import simd
import XCTest
@testable import HUD

/// 3D models are built with the sentence that brings them, and their labels stay readable.
@MainActor
final class SolidTests: XCTestCase {
    private static let samples = ["rocket", "earth-moon", "engine", "water", "bridge", "eye"]

    /// The beats the backend's own tests record for an explanation.
    private func beats(_ name: String) throws -> [SketchBeat] {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../..")
        let file = root.appendingPathComponent("codex-rs/sketch/fixtures/\(name)-beats.json").standardizedFileURL
        return try JSONDecoder().decode([SketchBeat].self, from: Data(contentsOf: file))
    }

    private func beat(_ index: Int, sketch: String = "a", continues: Bool = false, marks: String) throws -> SketchBeat {
        try JSONDecoder().decode(SketchBeat.self, from: Data("""
        {"sketchId": "\(sketch)", "title": "t", "continues": \(continues), "index": \(index), "count": 2,
         "replyId": "\(sketch)\(index)", "text": "A short sentence.", "marks": [\(marks)]}
        """.utf8))
    }

    private static func part(_ id: String, _ form: String, at: String = "[0,0,0]", more: String = "\"motions\":[]") -> String {
        """
        {"id":"\(id)","parent":null,"axis":"y","at":\(at),"turn":[0,0,0],"material":"dark","tint":null,"copies":null,
         "cut":0,"label":null,\(form),\(more)}
        """
    }

    private static func model(_ parts: [String]) -> String {
        """
        {"shape":"model","tone":"main","bold":false,"dashed":false,"id":"m","x":100,"y":100,"w":800,"h":600,
         "parts":[\(parts.joined(separator: ","))],"view":{"turn":25,"tilt":16,"zoom":1,"look":null,"light":null}}
        """
    }

    private static let ball = "\"solid\":\"ball\",\"size\":[1,1,1],\"hollow\":0"

    private func solids(_ beats: [SketchBeat]) -> [SolidMark] {
        beats.flatMap(\.marks).compactMap { if case let .solid(solid) = $0.shape { solid } else { nil } }
    }

    private func model(_ beats: [SketchBeat]) throws -> SolidModel {
        let marks = solids(beats)
        guard case let .place(_, frame, _, _, _)? = marks.first else { throw XCTSkip("no model") }
        return SolidModel(marks, frame: frame)
    }

    private func report(_ reply: String, _ played: Double, of received: Double) -> RealtimePlaybackProgress {
        RealtimePlaybackProgress(
            position: RealtimeAudioPosition(replyId: reply, itemId: "speech", part: 0),
            playedFrames: Int(played * Voice.sampleRate), receivedFrames: Int(received * Voice.sampleRate), allReceived: true)
    }

    func testAPartTheShellDoesNotKnowIsLeftOut() throws {
        let told = try beat(0, marks: Self.model([Self.part("a", Self.ball), Self.part("b", "\"solid\":\"tesseract\"")]))
        XCTAssertEqual(try model([told]).script.entries.map(\.part.id), ["a"])
    }

    func testPartsArriveOneAfterAnotherAndAllByTheEnd() {
        let early = (0..<4).map { SolidScript.arrival(of: $0, among: 4, at: 0.3) }
        XCTAssertGreaterThan(early[0], early[1])
        XCTAssertGreaterThan(early[1], early[2])
        XCTAssertEqual(early[3], 0)
        XCTAssertEqual((0..<4).map { SolidScript.arrival(of: $0, among: 4, at: 0) }, [0, 0, 0, 0])
        XCTAssertEqual((0..<4).map { SolidScript.arrival(of: $0, among: 4, at: 1) }, [1, 1, 1, 1])
    }

    func testEveryLabelHasAPlaceOffTheModelAndOffTheOthers() throws {
        for name in Self.samples {
            let model = try model(beats(name))
            for step in model.script.steps.indices {
                let shares = model.script.steps.indices.map { $0 <= step ? 1.0 : 0 }
                model.update(shares: shares, told: shares, passed: 0, clock: 0, still: true, ended: true)
                let shown = model.script.entries.indices.filter { model.script.built($0, shares) > 0 }
                let wanted = shown.compactMap { model.script.looks($0, shares).last?.look.label }
                XCTAssertEqual(Set(model.labels.map(\.text)), Set(wanted), "\(name) \(step)")

                var mask = SolidMask(model.frame.size)
                for index in shown where model.script.entries[index].part.isDrawn {
                    for copy in model.pose.copies[index] {
                        mask.draw(
                            model.cutMesh(index, model.cut(index, shares)), model.drawn(index, copy), model.camera,
                            model.frame.size, part: index)
                    }
                }
                let cover = SolidCover(mask)
                let frames = model.labels.map { label -> CGRect in
                    let size = SolidModel.size(label.text)
                    return CGRect(
                        x: label.middle.x - size.width / 2, y: label.middle.y - size.height / 2, width: size.width,
                        height: size.height)
                }
                for (index, frame) in frames.enumerated() {
                    let said = "\(name) \(step): \(model.labels[index].text)"
                    XCTAssertEqual(cover.count(in: frame), 0, said)
                    XCTAssertTrue(CGRect(origin: .zero, size: model.frame.size).contains(frame), said)
                    XCTAssertFalse(frames.dropFirst(index + 1).contains(where: frame.intersects), said)
                }
                let lines = zip(model.labels, frames).filter { $0.0.anchor != $0.0.middle }
                    .map { ($0.text, $0.anchor, SolidLabels.joint($1, $0.anchor)) }
                for (index, one) in lines.enumerated() {
                    for other in lines.dropFirst(index + 1) {
                        XCTAssertFalse(
                            SolidLabels.crosses(one.1, one.2, other.1, other.2), "\(name) \(step): \(one.0) and \(other.0)")
                    }
                }
            }
        }
    }

    func testATallModelFillsTheHeightOfItsBox() throws {
        let model = try model(beats("rocket"))
        let whole = model.script.steps.map { _ in 1.0 }
        model.update(shares: whole, told: whole, passed: 0, clock: 0, still: true, ended: true)
        let heights = model.script.entries.indices.flatMap { index in
            model.pose.copies[index].flatMap { copy in
                model.meshes[index].positions.map { model.camera.project(copy.moving($0), model.frame.size).y }
            }
        }
        let tall = CGFloat((heights.max() ?? 0) - (heights.min() ?? 0))
        XCTAssertGreaterThan(tall / SketchBoard.size.height, 0.78)
        XCTAssertGreaterThan(heights.min() ?? 0, 0)
    }

    func testLabelsStayApartWhileTheirPartsMove() throws {
        let model = try model(beats("engine"))
        let shares = model.script.steps.map { _ in 1.0 }
        var heights: Set<Int> = []
        for moment in 0..<30 {
            model.update(shares: shares, told: shares, passed: 0.1, clock: Double(moment) / 10, still: false, ended: true)
            let frames = model.labels.map { label -> CGRect in
                let size = SolidModel.size(label.text)
                return CGRect(
                    x: label.middle.x - size.width / 2, y: label.middle.y - size.height / 2, width: size.width, height: size.height)
            }
            for (index, frame) in frames.enumerated() {
                XCTAssertFalse(
                    frames.dropFirst(index + 1).contains { $0.insetBy(dx: 2, dy: 2).intersects(frame) },
                    "\(model.labels[index].text) at \(moment)")
            }
            if let piston = model.labels.first(where: { $0.text == "piston" }) { heights.insert(Int(piston.middle.y / 10)) }
        }
        XCTAssertGreaterThan(heights.count, 3, "the piston's label goes with it")
    }

    /// The rod of an engine: one end on the piston that slides, the other on the crank that turns.
    func testARodStaysJoinedToPartsThatMove() throws {
        let model = try model(beats("engine"))
        let index = try XCTUnwrap(model.script.index["rod"])
        let ends = try ["crown", "pin"].map { try XCTUnwrap(model.script.index[$0]) }
        let shares = model.script.steps.map { _ in 1.0 }
        var lengths: [Float] = []
        for moment in 0..<12 {
            model.update(shares: shares, told: shares, passed: 0.25, clock: Double(moment) / 4, still: false, ended: true)
            let rod = try XCTUnwrap(model.pose.copies[index].first)
            for (at, end) in zip([SIMD3<Float>(0, 0, 0), SIMD3<Float>(0, 1, 0)], ends) {
                let joint = try XCTUnwrap(model.pose.center(end, model.centers))
                XCTAssertLessThan(simd_distance(rod.moving(at), joint), 0.001)
            }
            lengths.append(simd_length(rod.columns.1))
        }
        // In step, so the rod hardly changes length.
        XCTAssertLessThan((lengths.max() ?? 0) - (lengths.min() ?? 0), 0.3)
    }

    func testNothingIsBuiltBeforeItsSentenceSoundsAndStoppingStopsItWhereItIs() throws {
        var timeline = SketchTimeline()
        let board = SketchBoard()
        timeline.add(try beat(0, marks: Self.model([
            Self.part("a", Self.ball), Self.part("b", Self.ball, at: "[2,0,0]"),
            Self.part("c", Self.ball, at: "[4,0,0]", more: "\"motions\":[{\"motion\":\"spin\",\"axis\":\"y\",\"every\":4,\"phase\":0}]"),
        ])))
        board.solids.follow(timeline)
        board.update(timeline, at: 0)
        XCTAssertEqual(board.solids.placed.count, 1, "made ready")
        XCTAssertFalse(board.solids.isShown)

        timeline.played(report("a0", 1, of: 4), at: 1)
        board.update(timeline, at: 1)
        timeline.played(report("a0", 1.1, of: 4), at: 1.1)
        board.update(timeline, at: 1.1)
        XCTAssertTrue(board.solids.isShown)
        XCTAssertTrue(board.solids.isMoving)

        timeline.stop(at: 1.1)
        for moment in 1...10 { board.update(timeline, at: 1.1 + Double(moment) / 10) }
        let shares = board.solids.placed.values.first?.shares, clock = board.solids.clock
        XCTAssertFalse(board.solids.isMoving)
        board.update(timeline, at: 60)
        XCTAssertEqual(board.solids.placed.values.first?.shares, shares)
        XCTAssertEqual(board.solids.clock, clock)
        XCTAssertLessThan(shares?.first ?? 1, 1)

        timeline.dismiss()
        board.solids.follow(timeline)
        XCTAssertTrue(board.solids.isEmpty)
    }

    func testAFollowUpChangesTheModelAndANewSketchReplacesIt() throws {
        var timeline = SketchTimeline()
        let board = SolidBoard()
        timeline.add(try beat(0, marks: Self.model([Self.part("a", Self.ball)])))
        timeline.played(report("a0", 1, of: 1), at: 0)
        let change = """
        {"shape":"change","tone":"main","bold":false,"dashed":false,"target":"m",
         "parts":[\(Self.part("b", Self.ball, at: "[2,0,0]"))],"edits":[],"remove":[],"highlight":null,"view":null}
        """
        timeline.add(try beat(0, sketch: "b", continues: true, marks: change))
        board.follow(timeline)
        XCTAssertEqual(board.placed.values.map { $0.model.script.entries.map(\.part.id) }, [["a", "b"]])
        timeline.played(report("b0", 1, of: 1), at: 5)

        timeline.add(try beat(0, sketch: "c", marks: Self.model([Self.part("z", Self.ball)])))
        board.follow(timeline)
        // The old one stays until the new one's first sentence sounds.
        XCTAssertEqual(board.placed.count, 2)
        timeline.played(report("c0", 1, of: 1), at: 9)
        board.follow(timeline)
        XCTAssertEqual(board.placed.values.map { $0.model.script.entries.map(\.part.id) }, [["z"]])
    }

    func testASentencePlaysItsOwnPartOfTheMovement() throws {
        // A valve that opens in the first quarter of its round, a flame seen in the third, and a
        // piston that goes down and up twice.
        let valve = "\"motions\":[{\"motion\":\"bob\",\"by\":[0,-1,0],\"rod\":null,\"every\":4,\"phase\":0,\"during\":[0,0.25]}]"
        let flame = "\"motions\":[{\"motion\":\"show\",\"every\":4,\"phase\":0,\"during\":[0.5,0.75]}]"
        let piston = "\"motions\":[{\"motion\":\"bob\",\"by\":[0,-2,0],\"rod\":3,\"every\":2,\"phase\":0}]"
        func change(_ play: String) -> String {
            """
            {"shape":"change","tone":"main","bold":false,"dashed":false,"target":"m",
             "parts":[],"edits":[],"remove":[],"highlight":null,"view":null,"play":\(play)}
            """
        }
        var timeline = SketchTimeline()
        let board = SketchBoard()
        timeline.add(try beat(0, marks: Self.model([
            Self.part("valve", Self.ball, more: valve), Self.part("flame", Self.ball, at: "[2,0,0]", more: flame),
            Self.part("piston", Self.ball, at: "[4,0,0]", more: piston),
        ])))
        timeline.add(try beat(1, marks: change("[2,3]")))
        board.solids.follow(timeline)
        var now = 0.0
        func hear(_ reply: String, until share: Double) {
            for _ in 0..<60 {
                now += 1.0 / 30
                timeline.played(report(reply, 4 * share, of: 4), at: now)
                board.update(timeline, at: now)
            }
        }
        func seen() throws -> [Float] {
            let model = try XCTUnwrap(board.solids.placed.values.first?.model)
            return [model.pose.copies[0][0].columns.3.y, model.pose.presence(1), model.pose.copies[2][0].columns.3.y]
        }
        hear("a0", until: 1)
        // Halfway through its sentence the crank has made a quarter turn: the rod, leaning, has
        // pulled the piston a little more than halfway.
        hear("a1", until: 0.5)
        let half = -(1 + 3 - Float(8).squareRoot())
        for (value, expected) in zip(try seen(), [0, 1, half] as [Float]) { XCTAssertEqual(value, expected, accuracy: 0.03) }
        // At its end the piston is down, and the flame has gone.
        hear("a1", until: 0.9999)
        for (value, expected) in zip(try seen(), [0, 0, -2] as [Float]) { XCTAssertEqual(value, expected, accuracy: 0.03) }
        // Told, it goes on by itself.
        timeline.played(report("a1", 4, of: 4), at: now)
        let before = try XCTUnwrap(board.solids.placed.values.first?.model.time)
        for _ in 0..<30 {
            now += 1.0 / 30
            board.update(timeline, at: now)
        }
        XCTAssertEqual(try XCTUnwrap(board.solids.placed.values.first?.model.time) - before, 1, accuracy: 0.05)
    }

    func testABallGoesOnAlongItsLineOnceThatIsDrawn() throws {
        func board(moving: Bool) throws -> SketchBoard {
            var timeline = SketchTimeline()
            let board = SketchBoard()
            timeline.add(try beat(0, marks: """
            {"shape":"trace","tone":"main","bold":false,"dashed":false,"points":[{"x":100,"y":100},{"x":900,"y":100}],
             "curved":false,"closed":false,"filled":false,"arrow":false,"moving":\(moving)}
            """))
            for moment in 1...8 {
                timeline.played(report("a0", Double(moment) / 8, of: 1), at: Double(moment) / 8)
                board.update(timeline, at: Double(moment) / 8)
            }
            return board
        }
        XCTAssertTrue(try board(moving: true).isMoving)
        XCTAssertFalse(try board(moving: false).isMoving)
    }

    func testReducedMotionHoldsEverythingStill() throws {
        let board = SketchBoard()
        board.reducesMotion = true
        var timeline = SketchTimeline()
        for beat in try beats("engine") { timeline.add(beat) }
        board.solids.follow(timeline)
        for (index, reply) in ["reply_0", "reply_1", "reply_2", "reply_3"].enumerated() {
            timeline.played(report(reply, 4, of: 4), at: Double(index))
            board.update(timeline, at: Double(index))
        }
        let model = try XCTUnwrap(board.solids.placed.values.first?.model)
        let (pose, camera) = (model.pose.copies, model.camera)
        board.update(timeline, at: 4.4)
        XCTAssertFalse(board.solids.isMoving)
        XCTAssertEqual(model.pose.copies, pose)
        XCTAssertEqual(model.camera, camera)
    }

    /// Off screen, as the demo writes its pictures: the model shows in its box and nowhere else.
    func testAModelIsDrawnInItsBox() throws {
        try XCTSkipIf(SolidBoard.queue == nil, "no graphics card")
        var timeline = SketchTimeline()
        timeline.add(try beat(0, marks: Self.model([Self.part("a", Self.ball)])))
        let board = SketchBoard()
        board.solids.follow(timeline)
        timeline.played(report("a0", 1, of: 1), at: 0)
        board.update(timeline, at: 0)
        let canvas = try XCTUnwrap(SketchBoard.canvas(SketchBoard.size, scale: 0.25))
        board.solids.draw(in: canvas, scale: 0.25)
        let image = NSBitmapImageRep(cgImage: try XCTUnwrap(canvas.makeImage()))
        // The middle of the box, and a corner of the board outside it.
        XCTAssertGreaterThan(image.colorAt(x: 125, y: 90)?.alphaComponent ?? 0, 0.9)
        XCTAssertEqual(image.colorAt(x: 350, y: 200)?.alphaComponent ?? 1, 0, accuracy: 0.01)
    }
}

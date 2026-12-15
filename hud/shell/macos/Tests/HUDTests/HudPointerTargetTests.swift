import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudPointerTargetTests: XCTestCase {
    private var location = NSPoint(x: 10, y: 10)
    private var questions: [(point: NSPoint, answer: @MainActor (Bool) -> Void)] = []
    private var applied: [Bool] = []

    private func makeTarget() -> HudPointerTarget {
        HudPointerTarget(
            location: { [unowned self] in location },
            ask: { [unowned self] point, answer in questions.append((point, answer)) },
            apply: { [unowned self] in applied.append($0) })
    }

    func testAppliesTheAnswerForThePointerStillThere() {
        let target = makeTarget()
        target.follow()
        questions[0].answer(true)
        XCTAssertEqual(applied, [true])
    }

    func testAsksAgainWhenThePointerMovedBeforeTheAnswer() {
        let target = makeTarget()
        target.follow()
        location = NSPoint(x: 400, y: 10)
        questions[0].answer(true)
        XCTAssertEqual(applied, [])
        XCTAssertEqual(questions.count, 2)
        XCTAssertEqual(questions[1].point, location)
        questions[1].answer(false)
        XCTAssertEqual(applied, [false])
    }

    func testAsksAgainWhenTheChangeCameWhileAsking() {
        let target = makeTarget()
        target.follow()
        target.follow()
        XCTAssertEqual(questions.count, 1)
        questions[0].answer(false)
        XCTAssertEqual(applied, [])
        XCTAssertEqual(questions.count, 2)
        questions[1].answer(true)
        XCTAssertEqual(applied, [true])
    }
}

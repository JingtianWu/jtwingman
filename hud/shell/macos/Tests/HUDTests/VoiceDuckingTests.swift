import CoreAudio
import XCTest
@testable import HUD

final class VoiceDuckingTests: XCTestCase {
    private func lowered(after events: [VoiceDuckingState.Event]) -> [Bool] {
        var state = VoiceDuckingState()
        return events.map { event in
            state.apply(event)
            return state.lowered
        }
    }

    func testMusicStaysLowFromThePressUntilTheSpokenReplyFinishes() {
        XCTAssertEqual(
            lowered(after: [
                .talkPressed,
                .talkReleased,
                // The wait while JT thinks.
                .turnEnded(replyRequested: true),
                .playback(active: true),
                // The reply is complete but still playing.
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, true, false])
    }

    func testToolWorkKeepsMusicLowUntilTheFollowUpReplyHasPlayed() {
        XCTAssertEqual(
            lowered(after: [
                .talkPressed, .talkReleased, .turnEnded(replyRequested: true),
                .playback(active: true),
                .responseDone(toolCall: true),
                .playback(active: false),
                // The tool's result is answered.
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, true, true, true, true, false])
    }

    func testMusicComesBackAtOnceWhenNoReplyFollows() {
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .turnEnded(replyRequested: false)]),
            [true, true, false])
        XCTAssertEqual(lowered(after: [.talkPressed, .talkDiscarded]), [true, false])
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .turnEnded(replyRequested: true), .stopPressed]),
            [true, true, true, false])
        // A reply that only chose to stay silent.
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .turnEnded(replyRequested: true), .responseDone(toolCall: false)]),
            [true, true, true, false])
    }

    func testPressingAgainDuringAReplyKeepsMusicLow() {
        XCTAssertEqual(
            lowered(after: [
                .talkPressed, .talkReleased, .turnEnded(replyRequested: true),
                .playback(active: true),
                .talkPressed,
                // JT's voice stops for the new press.
                .playback(active: false),
                .responseDone(toolCall: false),
                .talkReleased,
            ]),
            [true, true, true, true, true, true, true, true])
    }

    func testAnEarlierTurnEndingDuringANewPressKeepsMusicLow() {
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .talkPressed, .turnEnded(replyRequested: false)]),
            [true, true, true, true])
    }

    func testJTSpeakingWithoutATurnStaysLoweredUntilItsReplyIsDoneAndPlayed() {
        XCTAssertEqual(
            lowered(after: [
                .playback(active: true),
                // The queued audio ran out before the rest of the reply arrived.
                .playback(active: false),
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, false])
    }

    func testATypedRequestLeavesMusicUpUntilJTSpeaks() {
        XCTAssertEqual(
            lowered(after: [
                .textRequestSent,
                // The wait while JT thinks, then its reply.
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [false, true, true, false])
    }

    func testToolWorkBeforeJTHasSpokenLeavesMusicUp() {
        XCTAssertEqual(
            lowered(after: [
                .textRequestSent,
                // A tool call with nothing said first.
                .responseDone(toolCall: true),
                // The tool's result is spoken.
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [false, false, true, true, false])
    }

    func testAReplyRequestedAfterAStopDoesNotLowerMusic() {
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .stopPressed, .turnEnded(replyRequested: true)]),
            [true, true, false, false])
    }

    func testATypedRequestWhileJTSpeaksKeepsMusicLowIntoTheNewReply() {
        XCTAssertEqual(
            lowered(after: [
                .playback(active: true), .responseDone(toolCall: false),
                .textRequestSent,
                // JT's voice stops for the typed request.
                .playback(active: false),
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, true, true, false])
    }

    func testAlwaysListeningLowersFromTheUsersSpeechUntilTheReplyHasPlayed() {
        XCTAssertEqual(
            lowered(after: [
                .speechStarted,
                .speechStopped,
                // The wait while JT thinks.
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, false])
    }

    func testAlwaysListeningBringsMusicBackWhenTheReplyHasNoAudio() {
        XCTAssertEqual(
            lowered(after: [.speechStarted, .speechStopped, .responseDone(toolCall: false)]),
            [true, true, false])
    }

    func testCancellingPlaybackWithoutANewRequestBringsMusicBack() {
        XCTAssertEqual(
            lowered(after: [.playback(active: true), .playback(active: false), .responseCancelled]),
            [true, true, false])
    }

    func testTheCancelledReplyDoesNotEndTheWaitAfterTheUsersNewSpeech() {
        XCTAssertEqual(
            lowered(after: [
                .playback(active: true), .speechStarted, .playback(active: false),
                .speechStopped, .responseCancelled,
                .playback(active: true), .responseDone(toolCall: false), .playback(active: false),
            ]),
            [true, true, true, true, true, true, true, false])
    }

    func testSpeakingOverJTInAlwaysListeningKeepsMusicLowUntilTheNewReplyHasPlayed() {
        XCTAssertEqual(
            lowered(after: [
                .speechStarted, .speechStopped, .playback(active: true),
                // The user speaks again: JT's voice stops and its reply is cancelled.
                .speechStarted,
                .playback(active: false),
                .responseDone(toolCall: false),
                .speechStopped,
                .playback(active: true),
                .responseDone(toolCall: false),
                .playback(active: false),
            ]),
            [true, true, true, true, true, true, true, true, true, false])
    }

    func testTheSessionEndingBringsMusicBack() {
        XCTAssertEqual(
            lowered(after: [.talkPressed, .talkReleased, .responseDone(toolCall: true), .sessionEnded]),
            [true, true, true, false])
    }
}

@MainActor
final class OtherAudioDuckingTests: XCTestCase {
    private struct Call: Equatable {
        let device: AudioDeviceID
        let level: Float32
        let ramp: Float32
    }

    private var calls: [Call] = []
    private var output: AudioDeviceID? = 7

    private func makeDucking() -> OtherAudioDucking {
        OtherAudioDucking(
            duck: { [unowned self] device, level, ramp in
                self.calls.append(Call(device: device, level: level, ramp: ramp))
            },
            outputDevice: { [unowned self] in self.output })
    }

    func testStartingRestoresAudioLeftLoweredByAnEarlierRun() {
        _ = makeDucking()
        XCTAssertEqual(calls, [Call(device: 7, level: 1.0, ramp: 0)])
    }

    func testLoweringAndRestoringRampTheOutputDeviceOnce() {
        let ducking = makeDucking()
        calls = []
        ducking.set(lowered: true)
        ducking.set(lowered: true)
        ducking.set(lowered: false)
        ducking.set(lowered: false)
        XCTAssertEqual(calls, [Call(device: 7, level: 0.25, ramp: 0.5), Call(device: 7, level: 1.0, ramp: 0.5)])
    }

    func testQuittingWhileLoweredBringsTheAudioBack() {
        let ducking = makeDucking()
        ducking.set(lowered: true)
        calls = []
        ducking.restore()
        ducking.restore()
        XCTAssertEqual(calls, [Call(device: 7, level: 1.0, ramp: 0.5)])
    }

    func testTheLoweringMovesToANewOutputDevice() {
        let ducking = makeDucking()
        ducking.set(lowered: true)
        calls = []
        output = 9
        ducking.outputDeviceChanged()
        ducking.set(lowered: false)
        XCTAssertEqual(calls, [
            Call(device: 7, level: 1.0, ramp: 0.5), Call(device: 9, level: 0.25, ramp: 0.5),
            Call(device: 9, level: 1.0, ramp: 0.5),
        ])
    }

    func testVoiceProcessingStartingWhileNothingIsLoweredBringsOtherAudioBackAtOnce() {
        let ducking = makeDucking()
        calls = []
        ducking.reapply()
        XCTAssertEqual(calls, [Call(device: 7, level: 1.0, ramp: 0)])
    }

    func testVoiceProcessingStartingDuringAReplyKeepsOtherAudioAtJTsLevel() {
        let ducking = makeDucking()
        ducking.set(lowered: true)
        calls = []
        ducking.reapply()
        ducking.set(lowered: false)
        XCTAssertEqual(calls, [Call(device: 7, level: 0.25, ramp: 0), Call(device: 7, level: 1.0, ramp: 0.5)])
    }

    func testAnOutputChangeWhileNotLoweredLowersNothing() {
        let ducking = makeDucking()
        calls = []
        output = 9
        ducking.outputDeviceChanged()
        XCTAssertEqual(calls, [])
    }
}

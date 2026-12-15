import XCTest
@testable import HUD

@MainActor
final class WakeWordListenerTests: XCTestCase {
    /// An engine the test speaks for.
    @MainActor
    private final class StandInEngine: WakeWordEngine {
        private(set) var starts = 0
        private(set) var listening = false
        /// The frames of the current listen.
        private(set) var audio: [RealtimeTalkAudioFrame] = []
        /// The report callbacks of stopped listens, as a recognizer's late callbacks hold them.
        private(set) var stoppedListens: [@MainActor (WakeWordEngineEvent) -> Void] = []
        private var report: (@MainActor (WakeWordEngineEvent) -> Void)?
        /// What each `start` reports at once, as an engine that can't listen does.
        var refusal: WakeWordEngineEvent?

        func start(report: @escaping @MainActor (WakeWordEngineEvent) -> Void) {
            starts += 1
            audio = []
            listening = true
            self.report = report
            if let refusal { report(refusal) }
        }

        func append(_ frame: RealtimeTalkAudioFrame) {
            audio.append(frame)
        }

        func stop() {
            listening = false
            if let report { stoppedListens.append(report) }
            report = nil
        }

        func send(_ event: WakeWordEngineEvent) {
            report?(event)
        }
    }

    @MainActor
    private final class TestClock: WakeWordClock {
        private final class Pending: WakeWordTimer {
            let due: TimeInterval
            let order: Int
            let action: @MainActor () -> Void
            var cancelled = false

            init(due: TimeInterval, order: Int, action: @escaping @MainActor () -> Void) {
                self.due = due
                self.order = order
                self.action = action
            }

            func cancel() {
                cancelled = true
            }
        }

        private(set) var now: TimeInterval = 1_000
        private var pending: [Pending] = []
        private var made = 0

        func schedule(after delay: TimeInterval, _ action: @escaping @MainActor () -> Void) -> WakeWordTimer {
            made += 1
            let timer = Pending(due: now + delay, order: made, action: action)
            pending.append(timer)
            return timer
        }

        /// Moves time on, running each timer that falls due on the way at its own time.
        func advance(by seconds: TimeInterval) {
            let end = now + seconds
            while let next = pending
                .filter({ !$0.cancelled && $0.due <= end + 1e-9 })
                .min(by: { ($0.due, $0.order) < ($1.due, $1.order) })
            {
                pending.removeAll { $0 === next }
                now = max(now, next.due)
                next.action()
            }
            pending.removeAll { $0.cancelled }
            now = end
        }
    }

    /// What the talk keys' turn path did with the listener's wakes.
    private final class Turns {
        /// The audio each heard phrase handed over.
        var heard: [[RealtimeTalkAudioFrame]] = []
        /// Each turn end the listener asked for: true for the release, false for the take-back.
        var ends: [Bool] = []
        /// Whether a press begins a turn; without a live conversation it doesn't.
        var live = true
        /// Without a live conversation, whether the press woke resting voice instead.
        var wakesVoice = false
        var problems: [VoiceProblem?] = []
    }

    /// A listener whose wakes go to a stand-in for the talk keys' turn path: a press opens the
    /// turn, which forwards the microphone, and the listener's end closes it.
    private func make() -> (WakeWordListener, StandInEngine, TestClock, Turns) {
        let engine = StandInEngine()
        let clock = TestClock()
        let listener = WakeWordListener(engine: engine, clock: clock)
        let turns = Turns()
        listener.onHeard = { [unowned listener] audio in
            turns.heard.append(audio)
            guard turns.live else { return turns.wakesVoice ? .voiceWoken : .ignored }
            listener.setTurnOpen(true)
            return .turnBegan
        }
        listener.onTurnEnd = { [unowned listener] release in
            turns.ends.append(release)
            listener.setTurnOpen(false)
        }
        listener.onProblem = { turns.problems.append($0) }
        return (listener, engine, clock, turns)
    }

    /// On, in push to talk with its capture running.
    private func makeListening() -> (WakeWordListener, StandInEngine, TestClock, Turns) {
        let made = make()
        made.0.setEnabled(true)
        made.0.setAvailable(true)
        return made
    }

    /// `seconds` of audio alternating between plus and minus `peak`, so its RMS is `peak` over
    /// full scale.
    private func frame(peak: Int16, seconds: TimeInterval = 0.01) -> RealtimeTalkAudioFrame {
        let count = Int((seconds * Voice.sampleRate).rounded())
        let samples = (0..<count).map { $0.isMultiple(of: 2) ? peak : -peak }
        let data = samples.withUnsafeBufferPointer { Data(buffer: $0) }
        return RealtimeTalkAudioFrame(data: data, timestampMs: 0, rms: Float(TalkAudioLevel.pcm16RMS(data)))
    }

    private func samples(_ frame: RealtimeTalkAudioFrame) -> [Int16] {
        frame.data.withUnsafeBytes { Array($0.bindMemory(to: Int16.self)) }
    }

    private func peak(_ frame: RealtimeTalkAudioFrame) -> Int {
        samples(frame).map { Int($0.magnitude) }.max() ?? 0
    }

    private let speech: Int16 = 3_277
    /// Room noise: under the quietest speech, yet not the silence of a dead microphone.
    private let noise: Int16 = 16

    /// Turn audio in 10 ms frames as the capture delivers it, while time passes.
    private func feedTurn(_ listener: WakeWordListener, _ clock: TestClock, peak: Int16, seconds: TimeInterval) {
        for _ in 0..<Int((seconds / 0.01).rounded()) {
            listener.receiveTurnAudio(frame(peak: peak))
            clock.advance(by: 0.01)
        }
    }

    // MARK: - When it listens

    func testListensOnlyWhenOnInPushToTalkWhileNoTurnIsOpenAndJTIsSilent() {
        let (listener, engine, clock, _) = make()
        listener.setAvailable(true)
        XCTAssertEqual(engine.starts, 0, "the setting is off by default")
        listener.setEnabled(true)
        XCTAssertTrue(engine.listening)

        // A turn stops the listen, and its audio never reaches the engine.
        listener.setTurnOpen(true)
        XCTAssertFalse(engine.listening)
        listener.receive(frame(peak: speech))
        listener.receiveTurnAudio(frame(peak: speech))
        XCTAssertEqual(engine.audio.count, 0)
        listener.setTurnOpen(false)
        clock.advance(by: 0.69)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 0.02)
        XCTAssertTrue(engine.listening)
        XCTAssertEqual(engine.starts, 2, "a fresh listen")

        // So does JT speaking.
        listener.setPlaying(true)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 5)
        XCTAssertFalse(engine.listening)
        listener.setPlaying(false)
        clock.advance(by: 0.69)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 0.02)
        XCTAssertTrue(engine.listening)

        // With both, it starts 0.7 s after the later one ends.
        listener.setTurnOpen(true)
        listener.setPlaying(true)
        listener.setTurnOpen(false)
        clock.advance(by: 1)
        XCTAssertFalse(engine.listening)
        listener.setPlaying(false)
        clock.advance(by: 0.71)
        XCTAssertTrue(engine.listening)

        // Out of push to talk, or with its capture stopped, nothing listens.
        listener.setAvailable(false)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 5)
        XCTAssertFalse(engine.listening)
    }

    func testTurningTheSettingOffStopsListeningAndClearsItsProblem() {
        let (listener, engine, _, turns) = make()
        engine.refusal = .notAllowed
        listener.setEnabled(true)
        listener.setAvailable(true)
        XCTAssertEqual(listener.problem, .speechRecognitionDenied)

        listener.setEnabled(false)
        XCTAssertNil(listener.problem)
        XCTAssertEqual(turns.problems, [.speechRecognitionDenied, nil])

        // Turned on again, it tries afresh.
        engine.refusal = nil
        listener.setEnabled(true)
        XCTAssertTrue(engine.listening)
        XCTAssertNil(listener.problem)
    }

    // MARK: - Handing a heard phrase over

    func testAHeardPhraseHandsOverOnlyTheAudioFromItsEnd() throws {
        let (listener, engine, clock, turns) = makeListening()
        // Ten 10 ms frames, 0 to 100 ms, each with its own level.
        for index in 0..<10 {
            listener.receive(frame(peak: Int16(100 + index)))
            clock.advance(by: 0.01)
        }
        XCTAssertEqual(engine.audio.count, 10)
        XCTAssertTrue(turns.heard.isEmpty, "no audio leaves before the phrase is heard")

        // The phrase ended 45 ms in, inside the fifth frame.
        engine.send(.heard(triggerEnd: 0.045, commandHeard: false))
        let audio = try XCTUnwrap(turns.heard.first)
        XCTAssertEqual(audio.map { samples($0).count }, [120, 240, 240, 240, 240, 240])
        XCTAssertEqual(audio.map(peak), [104, 105, 106, 107, 108, 109])
        XCTAssertFalse(engine.listening, "the turn holds the microphone now")
    }

    func testHandedOverAudioReachesBackAtMostATurnsLimit() throws {
        let (listener, engine, clock, turns) = makeListening()
        // 130 one-second frames.
        for index in 0..<130 {
            listener.receive(frame(peak: Int16(1_000 + index), seconds: 1))
            clock.advance(by: 1)
        }
        // A phrase reported as ending long ago hands over only the last 120 s.
        engine.send(.heard(triggerEnd: 1, commandHeard: false))
        let audio = try XCTUnwrap(turns.heard.first)
        XCTAssertEqual(audio.map(peak), Array(1_010..<1_130))
    }

    func testAWakeThatBeginsNoTurnListensAfresh() {
        // Ignored for want of a conversation, or only waking resting voice: no turn either way.
        for wakesVoice in [false, true] {
            let (listener, engine, clock, turns) = makeListening()
            turns.live = false
            turns.wakesVoice = wakesVoice
            listener.receive(frame(peak: speech))
            engine.send(.heard(triggerEnd: 0, commandHeard: true))
            XCTAssertEqual(turns.heard.count, 1)
            XCTAssertFalse(engine.listening)

            clock.advance(by: 0.69)
            XCTAssertFalse(engine.listening)
            clock.advance(by: 0.02)
            XCTAssertTrue(engine.listening, "wakesVoice \(wakesVoice)")
            XCTAssertEqual(engine.audio.count, 0, "the old audio is gone")
            clock.advance(by: 5)
            XCTAssertEqual(turns.ends, [], "no turn to end")
            XCTAssertNil(listener.problem)
        }
    }

    func testAPhraseReportedJustAfterATurnEndsIsIgnored() {
        let (listener, engine, clock, turns) = makeListening()
        listener.setTurnOpen(true)
        listener.setTurnOpen(false)
        clock.advance(by: 0.1)
        // A capture rebuilt meanwhile starts a listen at once.
        listener.captureRestarted()
        XCTAssertTrue(engine.listening)
        clock.advance(by: 0.1)
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        XCTAssertEqual(turns.heard.count, 0)
        XCTAssertTrue(engine.listening)

        clock.advance(by: 0.2)
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        XCTAssertEqual(turns.heard.count, 1)
    }

    func testReportsOfAStoppedListenAreDropped() throws {
        let (listener, engine, clock, turns) = makeListening()
        listener.setTurnOpen(true)
        let stopped = try XCTUnwrap(engine.stoppedListens.last)
        listener.setTurnOpen(false)
        clock.advance(by: 0.71)
        XCTAssertEqual(engine.starts, 2)

        stopped(.heard(triggerEnd: 0, commandHeard: true))
        stopped(.ended(failed: true))
        stopped(.notAllowed)
        XCTAssertEqual(turns.heard.count, 0)
        XCTAssertTrue(engine.listening)
        XCTAssertNil(listener.problem)
        clock.advance(by: 5)
        XCTAssertEqual(engine.starts, 2)
    }

    // MARK: - Ending the wake's turn

    func testTheTurnEndsWithTheReleaseTwoSecondsAfterSpeech() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        feedTurn(listener, clock, peak: noise, seconds: 0.5)
        listener.receiveTurnAudio(frame(peak: speech))
        clock.advance(by: 0.01)
        feedTurn(listener, clock, peak: noise, seconds: 1.9)
        XCTAssertEqual(turns.ends, [], "1.9 s after the speech the turn is still open")
        // Turns are checked every 0.2 s.
        feedTurn(listener, clock, peak: noise, seconds: 0.3)
        XCTAssertEqual(turns.ends, [true])
    }

    func testATurnWithNoSpeechIsTakenBackAfterFiveSeconds() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        feedTurn(listener, clock, peak: noise, seconds: 4.9)
        XCTAssertEqual(turns.ends, [])
        // Turns are checked every 0.2 s.
        feedTurn(listener, clock, peak: noise, seconds: 0.5)
        XCTAssertEqual(turns.ends, [false])
    }

    func testWordsHeardWithThePhraseCountAsSpeech() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.heard(triggerEnd: 0, commandHeard: true))
        feedTurn(listener, clock, peak: noise, seconds: 1.9)
        XCTAssertEqual(turns.ends, [])
        feedTurn(listener, clock, peak: noise, seconds: 0.5)
        XCTAssertEqual(turns.ends, [true])
    }

    func testRoomNoiseAroundAPhraseSaidAloneIsNotSpeech() {
        let (listener, engine, clock, turns) = makeListening()
        // Noise loud enough to pass for speech against a floor that has heard nothing yet.
        let loudRoom: Int16 = 100
        for _ in 0..<60 {
            listener.receive(frame(peak: loudRoom))
            clock.advance(by: 0.01)
        }
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        XCTAssertEqual(turns.heard.first?.count, 60)
        feedTurn(listener, clock, peak: loudRoom, seconds: 4.9)
        XCTAssertEqual(turns.ends, [], "not taken for speech, which would end it after 2 s")
        feedTurn(listener, clock, peak: loudRoom, seconds: 0.5)
        XCTAssertEqual(turns.ends, [false])
    }

    func testNoiseBeforeAPhraseCalibratesATurnWithNoBufferedTail() {
        let (listener, engine, clock, turns) = makeListening()
        let loudRoom: Int16 = 100
        for _ in 0..<100 {
            listener.receive(frame(peak: loudRoom))
            clock.advance(by: 0.01)
        }
        for _ in 0..<40 {
            listener.receive(frame(peak: speech))
            clock.advance(by: 0.01)
        }
        // Recognition catches up with the microphone: no post-phrase audio to calibrate from.
        engine.send(.heard(triggerEnd: 1.4, commandHeard: false))
        XCTAssertEqual(turns.heard.first?.count, 0)
        feedTurn(listener, clock, peak: loudRoom, seconds: 4.9)
        XCTAssertEqual(turns.ends, [], "room noise is not a request")
        feedTurn(listener, clock, peak: loudRoom, seconds: 0.5)
        XCTAssertEqual(turns.ends, [false], "no request is taken back, never released")
    }

    func testSpeechAfterACalibratedWakeStillReleasesTheTurn() {
        let (listener, engine, clock, turns) = makeListening()
        let loudRoom: Int16 = 100
        for _ in 0..<100 {
            listener.receive(frame(peak: loudRoom))
            clock.advance(by: 0.01)
        }
        for _ in 0..<40 {
            listener.receive(frame(peak: speech))
            clock.advance(by: 0.01)
        }
        engine.send(.heard(triggerEnd: 1.4, commandHeard: false))
        feedTurn(listener, clock, peak: loudRoom, seconds: 0.5)
        listener.receiveTurnAudio(frame(peak: speech))
        feedTurn(listener, clock, peak: loudRoom, seconds: 1.9)
        XCTAssertEqual(turns.ends, [])
        feedTurn(listener, clock, peak: loudRoom, seconds: 0.4)
        XCTAssertEqual(turns.ends, [true])
    }

    func testSpeechImmediatelyAfterACalibratedWakeIsNotLost() {
        let (listener, engine, clock, turns) = makeListening()
        let loudRoom: Int16 = 100
        for _ in 0..<100 {
            listener.receive(frame(peak: loudRoom))
            clock.advance(by: 0.01)
        }
        for _ in 0..<40 {
            listener.receive(frame(peak: speech))
            clock.advance(by: 0.01)
        }
        engine.send(.heard(triggerEnd: 1.4, commandHeard: false))
        listener.receiveTurnAudio(frame(peak: speech))
        feedTurn(listener, clock, peak: loudRoom, seconds: 1.9)
        XCTAssertEqual(turns.ends, [])
        feedTurn(listener, clock, peak: loudRoom, seconds: 0.4)
        XCTAssertEqual(turns.ends, [true])
    }

    func testATurnStopsAfter120Seconds() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.heard(triggerEnd: 0, commandHeard: true))
        // Speech each second between room noise, so the turn never falls quiet.
        for second in 0..<120 {
            listener.receiveTurnAudio(frame(peak: speech))
            for _ in 0..<9 {
                clock.advance(by: 0.1)
                listener.receiveTurnAudio(frame(peak: noise, seconds: 0.1))
            }
            if second == 119 {
                XCTAssertEqual(turns.ends, [], "119.9 s after the wake the turn is still open")
            }
            clock.advance(by: 0.1)
        }
        clock.advance(by: 0.3)
        XCTAssertEqual(turns.ends, [true])
    }

    func testATalkKeysTurnIsLeftToTheKeys() {
        let (listener, _, clock, turns) = makeListening()
        listener.setTurnOpen(true)
        feedTurn(listener, clock, peak: noise, seconds: 10)
        listener.setTurnOpen(false)
        clock.advance(by: 10)
        XCTAssertEqual(turns.ends, [])
    }

    func testAWakesTurnClosedByTheKeysOrALostSessionIsNotEndedAgain() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        feedTurn(listener, clock, peak: noise, seconds: 1)
        listener.setTurnOpen(false)
        clock.advance(by: 10)
        XCTAssertEqual(turns.ends, [])
        XCTAssertTrue(engine.listening, "listening again")
    }

    // MARK: - Restarts

    func testAListenEndingWithAFinalResultStartsAgainAfterAPause() {
        // Held for the whole test, as `Voice` holds it: the engine only reports to it weakly.
        let (listener, engine, clock, _) = makeListening()
        engine.send(.ended(failed: false))
        XCTAssertFalse(engine.listening)
        clock.advance(by: 0.69)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 0.02)
        XCTAssertTrue(engine.listening)
        XCTAssertEqual(engine.starts, 2)
        XCTAssertNil(listener.problem, "a final result is no problem")
    }

    func testFailuresRestartAfterHalfASecondThenTwoAndTheThirdInARowShowsAProblem() {
        let (listener, engine, clock, turns) = makeListening()
        engine.send(.ended(failed: true))
        clock.advance(by: 0.49)
        XCTAssertEqual(engine.starts, 1)
        clock.advance(by: 0.02)
        XCTAssertEqual(engine.starts, 2)

        engine.send(.ended(failed: true))
        clock.advance(by: 1.99)
        XCTAssertEqual(engine.starts, 2)
        clock.advance(by: 0.02)
        XCTAssertEqual(engine.starts, 3)
        XCTAssertNil(listener.problem)

        engine.send(.ended(failed: true))
        XCTAssertEqual(listener.problem, .wakeWordFailed)
        clock.advance(by: 60)
        XCTAssertEqual(engine.starts, 3, "no more tries until Try again")

        listener.retry()
        XCTAssertTrue(engine.listening)
        XCTAssertNil(listener.problem)
        XCTAssertEqual(turns.problems, [.wakeWordFailed, nil])
    }

    func testAListenThatRanThirtySecondsCountsAsAFirstFailure() {
        // Held for the whole test, as `Voice` holds it: the engine only reports to it weakly.
        let (listener, engine, clock, _) = makeListening()
        defer { withExtendedLifetime(listener) {} }
        engine.send(.ended(failed: true))
        clock.advance(by: 0.51)
        XCTAssertEqual(engine.starts, 2)
        clock.advance(by: 30)
        engine.send(.ended(failed: true))
        clock.advance(by: 0.51)
        XCTAssertEqual(engine.starts, 3, "half a second again, not two")
    }

    func testACaptureRestartListensAfreshAndTriesAgainAfterRepeatedFailures() {
        let (listener, engine, clock, turns) = makeListening()
        listener.receive(frame(peak: speech))
        listener.captureRestarted()
        XCTAssertTrue(engine.listening)
        XCTAssertEqual(engine.starts, 2)
        XCTAssertEqual(engine.audio.count, 0, "the old audio is gone")
        engine.send(.heard(triggerEnd: 0, commandHeard: false))
        XCTAssertEqual(turns.heard.count, 1, "a phrase heard afterwards begins a turn")
        feedTurn(listener, clock, peak: noise, seconds: 5.3)
        clock.advance(by: 0.71)

        engine.send(.ended(failed: true))
        clock.advance(by: 0.51)
        engine.send(.ended(failed: true))
        clock.advance(by: 2.01)
        engine.send(.ended(failed: true))
        XCTAssertEqual(listener.problem, .wakeWordFailed)
        // As after sleep and wake: the new capture gets a fresh try.
        listener.captureRestarted()
        XCTAssertTrue(engine.listening)
        XCTAssertNil(listener.problem)
    }

    // MARK: - Problems

    func testWithoutSpeechRecognitionItShowsTheProblemAndWaits() {
        let (listener, engine, clock, turns) = make()
        engine.refusal = .notAllowed
        listener.setEnabled(true)
        listener.setAvailable(true)
        XCTAssertEqual(listener.problem, .speechRecognitionDenied)
        XCTAssertFalse(engine.listening)
        clock.advance(by: 10)
        listener.setPlaying(true)
        listener.setPlaying(false)
        clock.advance(by: 1)
        XCTAssertEqual(engine.starts, 1, "it waits instead of trying again")

        // Trying again while still refused leaves the problem as it was.
        listener.retry()
        XCTAssertEqual(engine.starts, 2)
        XCTAssertEqual(turns.problems, [.speechRecognitionDenied])

        engine.refusal = nil
        listener.retry()
        XCTAssertTrue(engine.listening)
        XCTAssertEqual(turns.problems, [.speechRecognitionDenied, nil])
    }

    func testWithoutRecognitionOnTheMacItShowsTheProblemAndWaits() {
        let (listener, engine, clock, _) = make()
        engine.refusal = .notOnDevice
        listener.setEnabled(true)
        listener.setAvailable(true)
        XCTAssertEqual(listener.problem, .wakeWordUnavailable)
        clock.advance(by: 10)
        XCTAssertEqual(engine.starts, 1)
    }

    func testAfterOpenSettingsSpeechRecognitionIsTriedEachSecondUntilAllowed() {
        let (listener, engine, clock, _) = make()
        engine.refusal = .notAllowed
        listener.setEnabled(true)
        listener.setAvailable(true)
        listener.watchForAccess()
        clock.advance(by: 1)
        XCTAssertEqual(engine.starts, 2)
        clock.advance(by: 1)
        XCTAssertEqual(engine.starts, 3)
        XCTAssertEqual(listener.problem, .speechRecognitionDenied)

        engine.refusal = nil
        clock.advance(by: 1)
        XCTAssertTrue(engine.listening)
        XCTAssertNil(listener.problem)
        clock.advance(by: 5)
        XCTAssertEqual(engine.starts, 4, "allowed, so no more tries")
    }

    func testAfterOpenSettingsTheTriesStopAfterAMinute() {
        let (listener, engine, clock, _) = make()
        engine.refusal = .notAllowed
        listener.setEnabled(true)
        listener.setAvailable(true)
        listener.watchForAccess()
        clock.advance(by: 60)
        XCTAssertEqual(engine.starts, 61)
        clock.advance(by: 10)
        XCTAssertEqual(engine.starts, 61)
        XCTAssertEqual(listener.problem, .speechRecognitionDenied)
    }

    func testTenSecondsOfSilenceShowAProblemThatALouderFrameClears() {
        let (listener, _, clock, turns) = makeListening()
        for _ in 0..<99 {
            listener.receive(frame(peak: 10, seconds: 0.1))
            clock.advance(by: 0.1)
        }
        XCTAssertNil(listener.problem)
        listener.receive(frame(peak: 10, seconds: 0.1))
        XCTAssertEqual(listener.problem, .microphoneSilent)

        listener.receive(frame(peak: 11))
        XCTAssertNil(listener.problem)
        XCTAssertEqual(turns.problems, [.microphoneSilent, nil])
    }

    func testTenSecondsWithoutAudioShowTheProblem() {
        let (listener, _, clock, _) = makeListening()
        clock.advance(by: 9.9)
        XCTAssertNil(listener.problem)
        clock.advance(by: 0.2)
        XCTAssertEqual(listener.problem, .microphoneSilent)

        listener.receive(frame(peak: speech))
        XCTAssertNil(listener.problem)
        // It goes quiet again.
        clock.advance(by: 10.1)
        XCTAssertEqual(listener.problem, .microphoneSilent)
    }

    func testACaptureRestartStartsTheSilenceCheckOver() {
        let (listener, _, clock, _) = makeListening()
        for _ in 0..<90 {
            listener.receive(frame(peak: 0, seconds: 0.1))
            clock.advance(by: 0.1)
        }
        listener.captureRestarted()
        for _ in 0..<90 {
            listener.receive(frame(peak: 0, seconds: 0.1))
            clock.advance(by: 0.1)
        }
        XCTAssertNil(listener.problem)
        for _ in 0..<10 {
            listener.receive(frame(peak: 0, seconds: 0.1))
            clock.advance(by: 0.1)
        }
        XCTAssertEqual(listener.problem, .microphoneSilent)
    }
}

import AVFoundation
import Speech
import XCTest
@testable import HUD

@MainActor
final class AppleSpeechWakeWordEngineTests: XCTestCase {
    @MainActor
    private final class StandInSpeech: SpeechRecognitionService {
        var authorizationStatus: SFSpeechRecognizerAuthorizationStatus = .authorized
        private(set) var askedForAuthorization: [@MainActor (SFSpeechRecognizerAuthorizationStatus) -> Void] = []
        private(set) var recognizersMade = 0
        var recognizer: StandInRecognizer? = StandInRecognizer()

        func requestAuthorization(_ done: @escaping @MainActor (SFSpeechRecognizerAuthorizationStatus) -> Void) {
            askedForAuthorization.append(done)
        }

        func recognizer(for locale: Locale) -> SpeechRecognizer? {
            recognizersMade += 1
            return recognizer
        }
    }

    @MainActor
    private final class StandInRecognizer: SpeechRecognizer {
        final class RecognitionTask: SpeechRecognitionTask {
            var cancelled = false
            func cancel() { cancelled = true }
        }

        var supportsOnDeviceRecognition = true
        var isAvailable = true
        private(set) var requests: [SFSpeechAudioBufferRecognitionRequest] = []
        private(set) var tasks: [RecognitionTask] = []
        private(set) var updates: [@MainActor (WakeWordRecognition?, Error?) -> Void] = []

        func recognize(
            _ request: SFSpeechAudioBufferRecognitionRequest,
            update: @escaping @MainActor (WakeWordRecognition?, Error?) -> Void) -> SpeechRecognitionTask
        {
            requests.append(request)
            updates.append(update)
            let task = RecognitionTask()
            tasks.append(task)
            return task
        }

        /// The latest task's next update: `words` are (text, start, duration) in seconds.
        func hears(_ transcript: String, _ words: [(String, TimeInterval, TimeInterval)], final: Bool = false) {
            var searchStart = transcript.startIndex
            let segments = words.map { word -> WakeWordSegment in
                let (text, start, duration) = word
                let range = transcript.range(of: text, range: searchStart..<transcript.endIndex)
                if let range { searchStart = range.upperBound }
                return WakeWordSegment(text: text, start: start, duration: duration, range: range)
            }
            updates.last?(WakeWordRecognition(transcript: transcript, segments: segments, isFinal: final), nil)
        }

        func fails() {
            updates.last?(nil, NSError(domain: "kAFAssistantErrorDomain", code: 1101))
        }
    }

    @MainActor
    private final class TestClock: WakeWordClock {
        private final class Pending: WakeWordTimer {
            let due: TimeInterval
            let action: @MainActor () -> Void
            var cancelled = false

            init(due: TimeInterval, action: @escaping @MainActor () -> Void) {
                self.due = due
                self.action = action
            }

            func cancel() {
                cancelled = true
            }
        }

        private(set) var now: TimeInterval = 500
        private var pending: [Pending] = []

        func schedule(after delay: TimeInterval, _ action: @escaping @MainActor () -> Void) -> WakeWordTimer {
            let timer = Pending(due: now + delay, action: action)
            pending.append(timer)
            return timer
        }

        func advance(by seconds: TimeInterval) {
            let end = now + seconds
            while let next = pending.filter({ !$0.cancelled && $0.due <= end + 1e-9 }).min(by: { $0.due < $1.due }) {
                pending.removeAll { $0 === next }
                now = max(now, next.due)
                next.action()
            }
            pending.removeAll { $0.cancelled }
            now = end
        }
    }

    private func make() -> (AppleSpeechWakeWordEngine, StandInSpeech, TestClock) {
        let speech = StandInSpeech()
        let clock = TestClock()
        let engine = AppleSpeechWakeWordEngine(speech: speech, clock: clock, locale: Locale(identifier: "en-US"))
        return (engine, speech, clock)
    }

    private func listen(_ engine: AppleSpeechWakeWordEngine) -> () -> [WakeWordEngineEvent] {
        var reports: [WakeWordEngineEvent] = []
        engine.start { reports.append($0) }
        return { reports }
    }

    /// `seconds` of quiet 24 kHz audio.
    private func audio(_ seconds: TimeInterval) -> RealtimeTalkAudioFrame {
        let count = Int((seconds * Voice.sampleRate).rounded())
        return RealtimeTalkAudioFrame(
            data: Data(count: count * MemoryLayout<Int16>.size), timestampMs: 0, rms: 0)
    }

    // MARK: - On the Mac only

    func testPassiveVoiceWakeRequiresOnDeviceRecognition() throws {
        let request = SFSpeechAudioBufferRecognitionRequest()

        try SpeechRecognitionRequestPolicy.configurePassiveVoiceWake(
            request,
            supportsOnDeviceRecognition: true)

        XCTAssertTrue(request.shouldReportPartialResults)
        XCTAssertEqual(request.taskHint, .dictation)
        XCTAssertTrue(request.requiresOnDeviceRecognition)
    }

    func testPassiveVoiceWakeRejectsUnsupportedLocales() {
        let request = SFSpeechAudioBufferRecognitionRequest()

        XCTAssertThrowsError(
            try SpeechRecognitionRequestPolicy.configurePassiveVoiceWake(request, supportsOnDeviceRecognition: false)
        ) { error in
            XCTAssertEqual(
                error as? SpeechRecognitionRequestPolicy.PolicyError, .onDeviceRecognitionUnavailable)
        }
    }

    func testWithoutRecognitionOnTheMacNothingIsRecognized() throws {
        let (engine, speech, _) = make()
        let recognizer = try XCTUnwrap(speech.recognizer)
        recognizer.supportsOnDeviceRecognition = false
        let reports = listen(engine)
        XCTAssertEqual(reports(), [.notOnDevice])
        XCTAssertEqual(recognizer.requests.count, 0)

        let (other, otherSpeech, _) = make()
        otherSpeech.recognizer = nil
        let otherReports = listen(other)
        XCTAssertEqual(otherReports(), [.notOnDevice], "no recognizer for the language")
    }

    func testEachListenRecognizesOnTheMacOnly() throws {
        let (engine, speech, _) = make()
        _ = listen(engine)
        let request = try XCTUnwrap(speech.recognizer?.requests.first)
        XCTAssertTrue(request.requiresOnDeviceRecognition)
        XCTAssertTrue(request.shouldReportPartialResults)
    }

    // MARK: - Speech Recognition permission

    func testWithoutSpeechRecognitionItRefusesAtOnce() {
        for status in [SFSpeechRecognizerAuthorizationStatus.denied, .restricted] {
            let (engine, speech, _) = make()
            speech.authorizationStatus = status
            let reports = listen(engine)
            XCTAssertEqual(reports(), [.notAllowed])
            XCTAssertEqual(speech.recognizer?.requests.count, 0)
            XCTAssertEqual(speech.askedForAuthorization.count, 0)
        }
    }

    func testItAsksForSpeechRecognitionWhenNotYetDecided() throws {
        let (engine, speech, _) = make()
        speech.authorizationStatus = .notDetermined
        let reports = listen(engine)
        XCTAssertEqual(reports(), [])
        XCTAssertEqual(speech.recognizer?.requests.count, 0)
        try XCTUnwrap(speech.askedForAuthorization.first)(.authorized)
        XCTAssertEqual(speech.recognizer?.requests.count, 1)
        XCTAssertEqual(reports(), [])

        let (refused, refusedSpeech, _) = make()
        refusedSpeech.authorizationStatus = .notDetermined
        let refusedReports = listen(refused)
        try XCTUnwrap(refusedSpeech.askedForAuthorization.first)(.denied)
        XCTAssertEqual(refusedReports(), [.notAllowed])
    }

    func testAudioBeforeSpeechRecognitionIsAllowedCountsTowardWhereThePhraseEnded() throws {
        let (engine, speech, _) = make()
        speech.authorizationStatus = .notDetermined
        let reports = listen(engine)
        engine.append(audio(2))
        try XCTUnwrap(speech.askedForAuthorization.first)(.authorized)
        speech.recognizer?.hears("hey jt what", [("hey", 0, 0.2), ("jt", 0.25, 0.25), ("what", 1.0, 0.2)])
        XCTAssertEqual(reports(), [.heard(triggerEnd: 2.5, commandHeard: true)])
    }

    // MARK: - Hearing the phrase

    func testThePhraseThenAPauseThenWordsIsHeardAtItsEnd() {
        let (engine, speech, _) = make()
        let reports = listen(engine)
        speech.recognizer?.hears("hey jt", [("hey", 0, 0.2), ("jt", 0.25, 0.25)])
        speech.recognizer?.hears(
            "hey jt what time is it",
            [("hey", 0, 0.2), ("jt", 0.25, 0.25), ("what", 1.1, 0.2), ("time", 1.3, 0.2), ("is", 1.5, 0.1), ("it", 1.6, 0.1)])
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: true)])
    }

    func testThePhraseAloneIsHeardAfterAPauseWithoutNewWords() {
        let (engine, speech, clock) = make()
        let reports = listen(engine)
        speech.recognizer?.hears("hey jt", [("hey", 0, 0.2), ("jt", 0.25, 0.25)])
        clock.advance(by: 0.5)
        XCTAssertEqual(reports(), [])
        clock.advance(by: 0.06)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: false)])
    }

    func testNewWordsWaitAgain() {
        let (engine, speech, clock) = make()
        let reports = listen(engine)
        speech.recognizer?.hears("hey jt", [("hey", 0, 0.2), ("jt", 0.25, 0.25)])
        clock.advance(by: 0.3)
        // Straight on, with no pause the gate would count.
        speech.recognizer?.hears("hey jt what", [("hey", 0, 0.2), ("jt", 0.25, 0.25), ("what", 0.55, 0.2)])
        clock.advance(by: 0.5)
        XCTAssertEqual(reports(), [], "the phrase alone no longer")
        clock.advance(by: 0.49)
        XCTAssertEqual(reports(), [])
        clock.advance(by: 0.02)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: true)])
    }

    func testWordsRunStraightOnAreHeardOnceASecondPassesWithoutNewWords() {
        let (engine, speech, clock) = make()
        let reports = listen(engine)
        speech.recognizer?.hears(
            "hey jt what time is it",
            [("hey", 0, 0.2), ("jt", 0.25, 0.25), ("what", 0.55, 0.2), ("time", 0.75, 0.2), ("is", 0.95, 0.1), ("it", 1.05, 0.1)])
        clock.advance(by: 0.99)
        XCTAssertEqual(reports(), [])
        clock.advance(by: 0.02)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: true)])
    }

    func testOrdinarySpeechIsNotHeard() {
        let (engine, speech, clock) = make()
        let reports = listen(engine)
        speech.recognizer?.hears(
            "I told JT about it",
            [("I", 0, 0.1), ("told", 0.2, 0.2), ("JT", 0.45, 0.3), ("about", 1.4, 0.2), ("it", 1.6, 0.1)])
        clock.advance(by: 5)
        XCTAssertEqual(reports(), [])
    }

    func testAFinalResultDecidesAtOnce() {
        let (engine, speech, _) = make()
        var reports = listen(engine)
        speech.recognizer?.hears(
            "hey jt what time is it",
            [("hey", 0, 0.2), ("jt", 0.25, 0.25), ("what", 0.55, 0.2), ("time", 0.75, 0.2), ("is", 0.95, 0.1), ("it", 1.05, 0.1)],
            final: true)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: true)])

        reports = listen(engine)
        speech.recognizer?.hears("hey jt", [("hey", 0, 0.2), ("jt", 0.25, 0.25)], final: true)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 0.5, commandHeard: false)])

        reports = listen(engine)
        speech.recognizer?.hears("good morning", [("good", 0, 0.2), ("morning", 0.25, 0.3)], final: true)
        XCTAssertEqual(reports(), [.ended(failed: false)])
    }

    func testWithoutWordTimesTheTurnStartsWhereThePhraseWasFirstHeard() {
        let (engine, speech, clock) = make()
        let reports = listen(engine)
        engine.append(audio(1))
        speech.recognizer?.hears("hey", [("hey", 0, 0)])
        engine.append(audio(0.5))
        speech.recognizer?.hears("hey jt", [("hey", 0, 0), ("jt", 0, 0)])
        engine.append(audio(0.3))
        speech.recognizer?.hears("hey jt what time", [("hey", 0, 0), ("jt", 0, 0), ("what", 0, 0), ("time", 0, 0)])
        clock.advance(by: 1.01)
        XCTAssertEqual(reports(), [.heard(triggerEnd: 1.5, commandHeard: true)])
    }

    // MARK: - A listen's end

    func testAnErrorEndsTheListenAsAFailure() {
        let (engine, speech, _) = make()
        let reports = listen(engine)
        speech.recognizer?.fails()
        XCTAssertEqual(reports(), [.ended(failed: true)])
    }

    func testAnUnavailableRecognizerFailsTheListen() {
        let (engine, speech, _) = make()
        speech.recognizer?.isAvailable = false
        let reports = listen(engine)
        XCTAssertEqual(reports(), [.ended(failed: true)])
    }

    func testResultsOfAnEarlierListenAreDropped() throws {
        let (engine, speech, clock) = make()
        let first = listen(engine)
        let recognizer = try XCTUnwrap(speech.recognizer)
        let earlier = try XCTUnwrap(recognizer.updates.first)
        speech.recognizer?.hears("hey jt", [("hey", 0, 0.2), ("jt", 0.25, 0.25)])
        engine.stop()
        XCTAssertTrue(recognizer.tasks[0].cancelled)

        let second = listen(engine)
        earlier(WakeWordRecognition(transcript: "hey jt", segments: [], isFinal: true), nil)
        earlier(nil, NSError(domain: "kAFAssistantErrorDomain", code: 216))
        clock.advance(by: 2)
        XCTAssertEqual(first(), [], "its pending check was stopped with it")
        XCTAssertEqual(second(), [])
    }

    func testOneRecognizerServesEveryListen() {
        let (engine, speech, _) = make()
        _ = listen(engine)
        engine.stop()
        _ = listen(engine)
        _ = listen(engine)
        XCTAssertEqual(speech.recognizersMade, 1)
        XCTAssertEqual(speech.recognizer?.requests.count, 3)
    }

    // MARK: - Audio and language

    func testFramesReachTheRecognizerAsFloatAudio() throws {
        let samples: [Int16] = [0, 16_384, -32_767, 32_767]
        let frame = RealtimeTalkAudioFrame(
            data: samples.withUnsafeBufferPointer { Data(buffer: $0) }, timestampMs: 0, rms: 0)
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: Voice.sampleRate, channels: 1))
        let buffer = try XCTUnwrap(AppleSpeechWakeWordEngine.buffer(from: frame, format: format))
        XCTAssertEqual(buffer.frameLength, 4)
        let channel = try XCTUnwrap(buffer.floatChannelData?[0])
        XCTAssertEqual((0..<4).map { channel[$0] }, [0, Float(16_384) / 32_767, -1, 1])
    }

    func testJTListensInEnglish() {
        XCTAssertEqual(AppleSpeechWakeWordEngine.englishLocale(from: Locale(identifier: "en-GB")).identifier, "en-GB")
        XCTAssertEqual(AppleSpeechWakeWordEngine.englishLocale(from: Locale(identifier: "zh-CN")).identifier, "en-US")
    }
}

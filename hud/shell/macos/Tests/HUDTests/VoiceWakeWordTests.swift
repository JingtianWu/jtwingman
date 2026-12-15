import XCTest
@testable import HUD

/// `Voice` with the talk keys' real turn path and stand-ins for the microphone, the player and
/// the wake-word engine.
@MainActor
final class VoiceWakeWordTests: XCTestCase {
    @MainActor
    private final class StandInCapture: PushToTalkCapture {
        var onRunningChanged: (@MainActor (Bool) -> Void)?
        private(set) var starts = 0
        private var onAudio: (@Sendable (RealtimeTalkAudioFrame) -> Void)?
        private var onFailure: (@MainActor (String) -> Void)?

        func start(
            targetSampleRate: Double,
            onAudio: @escaping @Sendable (RealtimeTalkAudioFrame) -> Void,
            onFailure: @escaping @MainActor (String) -> Void) throws
        {
            starts += 1
            self.onAudio = onAudio
            self.onFailure = onFailure
        }

        func inputSelectionDidChange() {}

        func stop() {
            onAudio = nil
            onFailure = nil
        }

        /// A frame from the microphone, delivered as the capture delivers it.
        func hears(_ frame: RealtimeTalkAudioFrame) {
            onAudio?(frame)
        }

        func fails() {
            onFailure?("the microphone went away")
        }
    }

    @MainActor
    private final class StandInEngine: WakeWordEngine {
        private(set) var starts = 0
        private(set) var listening = false
        private(set) var audio: [RealtimeTalkAudioFrame] = []
        private var report: (@MainActor (WakeWordEngineEvent) -> Void)?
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

        private(set) var now: TimeInterval = 2_000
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

    /// The app's side of the talk keys' turns, as `AppDelegate` is.
    @MainActor
    private final class Host: PushToTalkHost {
        weak var voice: Voice?
        var liveThreadId: String? = "thread-1"
        var voiceThreadId: String? = "thread-1"
        var voiceRests = false
        private(set) var wakes = 0
        private(set) var voiceTurns: [VoiceTurnAction] = []
        private(set) var bars: [HudEvent] = []

        var activeInputMode: VoiceInputMode { voice?.inputMode ?? .pushToTalk }
        func stopPlayback() { voice?.stopPlayback() }
        func setForwarding(_ forwarding: Bool) { voice?.setForwarding(forwarding) }
        func sendVoiceTurn(_ action: VoiceTurnAction, threadId: String) { voiceTurns.append(action) }
        func switchInputMode(to mode: VoiceInputMode) { voice?.setInputMode(mode) }
        func updateDucking(_ event: VoiceDuckingState.Event) {}
        func observe(_ event: HudEvent) { bars.append(event) }
        func wakeVoice() { wakes += 1 }
    }

    private final class Sent {
        /// Microphone access the stand-in answers; refused, no capture ever starts.
        var microphoneAllowed = true
        var audio: [RealtimeTalkAudioFrame] = []
        var problems: [VoiceProblem?] = []
        var playback: [Bool] = []
    }

    private struct Rig {
        let voice: Voice
        let capture: StandInCapture
        let engine: StandInEngine
        let clock: TestClock
        let host: Host
        let turns: PushToTalkTurns
        let sent: Sent
    }

    private func make(wakeWord: Bool = true) async -> Rig {
        let sent = Sent()
        let capture = StandInCapture()
        let engine = StandInEngine()
        let clock = TestClock()
        let voice = Voice(
            inputMode: .pushToTalk,
            conversationCapture: MacRealtimeTalkAudioCapture(),
            pushToTalkCapture: capture,
            playback: RealtimePCMPlayer(
                prepare: { _ in }, schedule: { _, _ in }, stop: {}, reconnect: {}, isRunning: { true }),
            requestMicrophoneAccess: { answer in answer(sent.microphoneAllowed) },
            wakeWordEngine: engine,
            clock: clock)
        let host = Host()
        host.voice = voice
        let turns = PushToTalkTurns(host: host)
        // As the app joins them.
        voice.onWakeWordAction = { turns.handle($0) }
        voice.onProblem = { sent.problems.append($0) }
        voice.onPlaybackActivity = { sent.playback.append($0) }
        voice.setWakeWord(wakeWord)
        voice.start { sent.audio.append($0) }
        await settle()
        return Rig(voice: voice, capture: capture, engine: engine, clock: clock, host: host, turns: turns, sent: sent)
    }

    /// Lets the main actor run what the capture and the microphone answer queued.
    private func settle() async {
        for _ in 0..<20 { await Task.yield() }
    }

    private func frame(peak: Int16) -> RealtimeTalkAudioFrame {
        let samples = (0..<240).map { $0.isMultiple(of: 2) ? peak : -peak }
        let data = samples.withUnsafeBufferPointer { Data(buffer: $0) }
        return RealtimeTalkAudioFrame(data: data, timestampMs: 0, rms: Float(TalkAudioLevel.pcm16RMS(data)))
    }

    private func peak(_ frame: RealtimeTalkAudioFrame) -> Int {
        frame.data.withUnsafeBytes { Array($0.bindMemory(to: Int16.self)) }.map { Int($0.magnitude) }.max() ?? 0
    }

    // MARK: - No audio leaves the Mac until "Hey JT" is heard

    func testAudioStaysOnTheMacUntilThePhraseThenGoesFromItsEndAsOneTalkKeyTurn() async {
        let rig = await make()
        XCTAssertEqual(rig.capture.starts, 1)
        XCTAssertTrue(rig.engine.listening)
        for index in 0..<10 { rig.capture.hears(frame(peak: Int16(100 + index))) }
        await settle()
        XCTAssertEqual(rig.engine.audio.count, 10)
        XCTAssertTrue(rig.sent.audio.isEmpty, "nothing is sent before the phrase is heard")
        XCTAssertEqual(rig.host.voiceTurns, [])

        // The phrase ended 45 ms in: the turn begins with the talk keys' press, then the audio
        // from there on is sent, none from before.
        rig.engine.send(.heard(triggerEnd: 0.045, commandHeard: false))
        XCTAssertEqual(rig.host.voiceTurns, [.begin])
        XCTAssertEqual(rig.host.bars, [.talkPressed], "the bars show listening")
        XCTAssertEqual(rig.sent.audio.map(peak), [104, 105, 106, 107, 108, 109])
        XCTAssertEqual(rig.sent.audio.first?.data.count, 120 * MemoryLayout<Int16>.size)

        // Live audio follows on the same path, and the engine hears none of it.
        rig.capture.hears(frame(peak: 16))
        await settle()
        XCTAssertEqual(rig.sent.audio.map(peak).last, 16)
        XCTAssertFalse(rig.engine.listening)

        // Nothing more was said: the turn is taken back, as with Fn while holding.
        rig.clock.advance(by: 5.5)
        XCTAssertEqual(rig.host.voiceTurns, [.begin, .discard])
        XCTAssertEqual(rig.host.bars, [.talkPressed, .talkDiscarded])

        // Afterwards the audio stays on the Mac again.
        rig.clock.advance(by: 0.71)
        XCTAssertTrue(rig.engine.listening)
        let sentBefore = rig.sent.audio.count
        rig.capture.hears(frame(peak: 300))
        await settle()
        XCTAssertEqual(rig.sent.audio.count, sentBefore)
        XCTAssertEqual(rig.engine.audio.count, 1)
    }

    func testARequestAfterThePhraseEndsWithTheTalkKeysRelease() async {
        let rig = await make()
        rig.engine.send(.heard(triggerEnd: 0, commandHeard: true))
        rig.clock.advance(by: 2.5)
        XCTAssertEqual(rig.host.voiceTurns, [.begin, .end])
        XCTAssertEqual(rig.host.bars, [.talkPressed, .talkReleased])
    }

    func testAWakeWithNoLiveConversationIsIgnored() async {
        let rig = await make()
        rig.host.liveThreadId = nil
        rig.capture.hears(frame(peak: 100))
        await settle()
        rig.engine.send(.heard(triggerEnd: 0, commandHeard: true))
        XCTAssertEqual(rig.host.voiceTurns, [])
        XCTAssertEqual(rig.host.bars, [])
        XCTAssertTrue(rig.sent.audio.isEmpty)
        rig.clock.advance(by: 0.71)
        XCTAssertEqual(rig.engine.starts, 2, "listening afresh")
        XCTAssertTrue(rig.engine.listening)
    }

    func testThePhraseWakesARestingVoiceAndSendsNothing() async {
        let rig = await make()
        rig.host.liveThreadId = nil
        rig.host.voiceRests = true
        rig.capture.hears(frame(peak: 100))
        await settle()
        rig.engine.send(.heard(triggerEnd: 0, commandHeard: true))
        XCTAssertEqual(rig.host.wakes, 1)
        XCTAssertEqual(rig.host.voiceTurns, [], "the wake only wakes voice")
        XCTAssertTrue(rig.sent.audio.isEmpty)
        rig.clock.advance(by: 0.71)
        XCTAssertTrue(rig.engine.listening, "listening afresh for the next phrase")
    }

    // MARK: - Pauses

    func testTheTalkKeysAndJTSpeakingPauseListening() async {
        let rig = await make()
        rig.turns.handle(.pushToTalkDown)
        XCTAssertFalse(rig.engine.listening)
        rig.capture.hears(frame(peak: 100))
        await settle()
        XCTAssertEqual(rig.sent.audio.count, 1, "the keys' turn is sent as before")
        XCTAssertEqual(rig.engine.audio.count, 0)
        rig.turns.handle(.pushToTalkUp)
        rig.clock.advance(by: 0.71)
        XCTAssertTrue(rig.engine.listening)

        rig.voice.playback.onActivity?(true)
        XCTAssertFalse(rig.engine.listening)
        rig.voice.playback.onActivity?(false)
        rig.clock.advance(by: 0.71)
        XCTAssertTrue(rig.engine.listening)
        XCTAssertEqual(rig.sent.playback, [true, false], "the app still hears about JT's speech")
    }

    func testACaptureRebuiltAroundSleepListensAfresh() async {
        let rig = await make()
        rig.capture.onRunningChanged?(false)
        XCTAssertFalse(rig.engine.listening, "released for sleep")
        rig.capture.onRunningChanged?(true)
        XCTAssertTrue(rig.engine.listening)
        XCTAssertEqual(rig.engine.starts, 2)
        rig.engine.send(.heard(triggerEnd: 0, commandHeard: false))
        XCTAssertEqual(rig.host.voiceTurns, [.begin])
    }

    // MARK: - Off, Always Listening, problems

    func testOffOrInAlwaysListeningNothingListensForThePhrase() async {
        let off = await make(wakeWord: false)
        off.capture.hears(frame(peak: 100))
        await settle()
        XCTAssertEqual(off.engine.starts, 0)
        XCTAssertTrue(off.sent.audio.isEmpty)

        let always = await make()
        XCTAssertTrue(always.engine.listening)
        always.sent.microphoneAllowed = false
        always.voice.setInputMode(.alwaysListening)
        await settle()
        XCTAssertFalse(always.engine.listening, "Always Listening hears turns by itself")
        always.clock.advance(by: 5)
        XCTAssertFalse(always.engine.listening)
    }

    func testAWakeWordProblemIsShownAfterAnyMicrophoneProblem() async {
        let rig = await make(wakeWord: false)
        rig.engine.refusal = .notAllowed
        rig.voice.setWakeWord(true)
        XCTAssertEqual(rig.voice.problem, .speechRecognitionDenied)

        rig.capture.fails()
        XCTAssertEqual(rig.voice.problem, .microphoneRestarting)
        rig.voice.stop()
        XCTAssertEqual(rig.voice.problem, .speechRecognitionDenied)

        rig.voice.setWakeWord(false)
        XCTAssertNil(rig.voice.problem)
        XCTAssertEqual(rig.sent.problems, [.speechRecognitionDenied, .microphoneRestarting, .speechRecognitionDenied, nil])
    }
}

import Foundation

/// What a heard "Hey JT" led to.
enum WakeWordHandoff: Equatable {
    /// The talk keys' turn began, and the phrase's audio went to it.
    case turnBegan
    /// Voice was resting after the provider's idle end: the phrase only woke it.
    case voiceWoken
    /// No conversation could take it.
    case ignored
}

/// Listens for "Hey JT" in push to talk's microphone audio while JT could take a turn, hands a
/// heard phrase to the talk keys' turn with the audio from the phrase's end, and ends that turn
/// by the speech it hears. What hears the phrase is the `WakeWordEngine`.
@MainActor
final class WakeWordListener {
    /// A fresh listen starts this long after a turn, JT's speech, a final result or an ignored
    /// wake, so the next phrase is heard in clean audio.
    static let restartDelay: TimeInterval = 0.7
    /// A phrase reported this soon after a turn ends is a late report, and is ignored.
    static let cooldownAfterTurn: TimeInterval = 0.35
    /// A wake's turn ends this long after the last speech once there was speech, this long
    /// after the wake when there was none, and at the latest `turnLimit` after the wake.
    static let silenceAfterSpeech: TimeInterval = 2
    static let silenceWithoutSpeech: TimeInterval = 5
    static let turnLimit: TimeInterval = 120
    static let turnCheckInterval: TimeInterval = 0.2
    /// Speech is a frame this many times above the adaptive noise floor, and at least this loud.
    static let speechAboveFloor = 6.0
    static let minimumSpeechRMS = 1e-3
    /// A microphone whose frames stay this quiet (PCM16 peak), or that delivers no frames, for
    /// `silentSeconds` delivers only silence.
    static let silentPeak = 10
    static let silentSeconds: TimeInterval = 10
    /// After Open Settings, Speech Recognition is tried this often, this many times.
    static let accessCheckInterval: TimeInterval = 1
    static let accessChecks = 60

    /// Begins the talk keys' turn for a heard phrase with the audio from the phrase's end, in
    /// order, and says what the phrase led to.
    var onHeard: (([RealtimeTalkAudioFrame]) -> WakeWordHandoff)?
    /// Ends the turn a heard phrase began: true for the talk keys' release, false for their
    /// take-back when no speech followed.
    var onTurnEnd: ((Bool) -> Void)?
    /// Called when what stops JT hearing "Hey JT" changes.
    var onProblem: ((VoiceProblem?) -> Void)?
    private(set) var problem: VoiceProblem? {
        didSet {
            if problem != oldValue {
                onProblem?(problem)
            }
        }
    }

    private let engine: WakeWordEngine
    private let clock: WakeWordClock

    private var enabled = false
    private var available = false
    private var turnOpen = false
    private var playing = false

    private var listen: Listen?
    private var listenGeneration: UInt64 = 0
    private var restartTimer: WakeWordTimer?
    /// Listening waits for `retry` after the engine said it can't, or failed too often.
    private var waitingForRetry = false
    private var rapidFailures = 0
    private var cooldownUntil: TimeInterval?

    private var wakeTurn: WakeTurn?
    private var handingOver = false
    private var turnTimer: WakeWordTimer?
    private var noiseFloorRMS = 1e-4
    private var noiseFloorSamples: [Double] = []

    private var silentSamples = 0
    private var lastFrameAt: TimeInterval?
    private var frameTimer: WakeWordTimer?
    private var accessTimer: WakeWordTimer?

    init(engine: WakeWordEngine, clock: WakeWordClock) {
        self.engine = engine
        self.clock = clock
    }

    /// Listens only with the setting on, in push to talk with its capture running, while no
    /// turn holds the microphone and JT isn't speaking.
    private var armed: Bool {
        enabled && available && !turnOpen && !playing && wakeTurn == nil
    }

    /// The setting. Turned off, nothing listens and nothing is wrong with "Hey JT"; a turn a
    /// wake began still ends by what it hears.
    func setEnabled(_ enabled: Bool) {
        guard enabled != self.enabled else { return }
        self.enabled = enabled
        guard enabled else {
            pause()
            waitingForRetry = false
            rapidFailures = 0
            accessTimer?.cancel()
            accessTimer = nil
            silentSamples = 0
            problem = nil
            return
        }
        startListeningNow()
    }

    /// Push to talk is the mode and its capture runs.
    func setAvailable(_ available: Bool) {
        guard available != self.available else { return }
        self.available = available
        if available {
            startListeningNow()
        } else {
            pause()
        }
    }

    /// A turn, the talk keys' or a wake's, holds the microphone, or ended.
    func setTurnOpen(_ open: Bool) {
        guard open != turnOpen else { return }
        turnOpen = open
        guard !open else {
            // A wake's own turn is set up once the hand-over returns.
            if !handingOver { pause() }
            return
        }
        // Ended by the talk keys, a lost session, or this listener's own end.
        stopWatchingTurn()
        cooldownUntil = clock.now + Self.cooldownAfterTurn
        startListeningLater(after: Self.restartDelay)
    }

    /// JT's reply is playing, or stopped: push to talk's capture has no echo cancellation, and
    /// JT says its own name.
    func setPlaying(_ playing: Bool) {
        guard playing != self.playing else { return }
        self.playing = playing
        if playing {
            pause()
        } else {
            startListeningLater(after: Self.restartDelay)
        }
    }

    /// Push to talk's capture was built again, as around sleep and microphone changes: listening
    /// starts afresh and the silence check starts over.
    func captureRestarted() {
        silentSamples = 0
        if problem == .microphoneSilent { problem = nil }
        rapidFailures = 0
        if problem == .wakeWordFailed { waitingForRetry = false }
        guard !waitingForRetry else { return }
        stopListen()
        startListeningNow()
    }

    /// Starts listening again after Try again, or once Speech Recognition may be allowed.
    func retry() {
        waitingForRetry = false
        rapidFailures = 0
        startListeningNow()
    }

    /// After Open Settings: tries Speech Recognition again each second for a minute, until it
    /// is allowed.
    func watchForAccess() {
        accessTimer?.cancel()
        scheduleAccessCheck(remaining: Self.accessChecks)
    }

    /// The microphone's frames while no turn is open.
    func receive(_ frame: RealtimeTalkAudioFrame) {
        guard listen != nil else { return }
        listen?.append(frame, keeping: Int(Self.turnLimit * Voice.sampleRate))
        lastFrameAt = clock.now
        noteSilence(frame)
        // Learn the room before the phrase. Use the quieter half of the initial frames,
        // then hold that baseline so the wake itself doesn't become the noise floor.
        if noiseFloorSamples.count < 22 {
            noiseFloorSamples.append(Double(frame.rms))
            if noiseFloorSamples.count == 22 {
                let quiet = noiseFloorSamples.sorted().prefix(max(6, noiseFloorSamples.count / 2))
                noiseFloorRMS = max(1e-7, quiet.reduce(0, +) / Double(quiet.count))
            }
        }
        engine.append(frame)
    }

    /// The frames of an open turn; only a wake's own turn is watched.
    func receiveTurnAudio(_ frame: RealtimeTalkAudioFrame) {
        guard wakeTurn != nil else { return }
        noteLevel(frame)
    }

    // MARK: - Listening

    private func pause() {
        restartTimer?.cancel()
        restartTimer = nil
        stopListen()
    }

    private func startListeningNow() {
        restartTimer?.cancel()
        restartTimer = nil
        startListen()
    }

    private func startListeningLater(after delay: TimeInterval) {
        restartTimer?.cancel()
        restartTimer = clock.schedule(after: delay) { [weak self] in
            guard let self else { return }
            self.restartTimer = nil
            self.startListen()
        }
    }

    private func startListen() {
        guard armed, listen == nil, !waitingForRetry else { return }
        listenGeneration &+= 1
        let generation = listenGeneration
        noiseFloorRMS = 1e-4
        noiseFloorSamples.removeAll(keepingCapacity: true)
        listen = Listen(generation: generation, startedAt: clock.now)
        engine.start { [weak self] event in self?.handle(event, from: generation) }
        // An engine that can't listen says so at once; then the problem it set stays.
        guard listen?.generation == generation else { return }
        if problem == .speechRecognitionDenied || problem == .wakeWordUnavailable || problem == .wakeWordFailed {
            problem = nil
        }
        lastFrameAt = clock.now
        scheduleFrameCheck(after: Self.silentSeconds)
    }

    private func stopListen() {
        frameTimer?.cancel()
        frameTimer = nil
        guard listen != nil else { return }
        listen = nil
        listenGeneration &+= 1
        engine.stop()
    }

    private func handle(_ event: WakeWordEngineEvent, from generation: UInt64) {
        // A stopped listen's late report.
        guard let listen, listen.generation == generation else { return }
        switch event {
        case let .heard(triggerEnd, commandHeard):
            if let cooldownUntil, clock.now < cooldownUntil { return }
            hearPhrase(endingAt: triggerEnd, commandHeard: commandHeard)
        case .notAllowed:
            log("\"Hey JT\" needs Speech Recognition, which isn't allowed; the talk keys still work")
            wait(for: .speechRecognitionDenied)
        case .notOnDevice:
            log("\"Hey JT\" needs speech recognition on this Mac, which it doesn't have; the talk keys still work")
            wait(for: .wakeWordUnavailable)
        case .ended(failed: false):
            stopListen()
            startListeningLater(after: Self.restartDelay)
        case .ended(failed: true):
            let ranFor = clock.now - listen.startedAt
            stopListen()
            let attempt = RestartPacing.attempt(previousRapidFailures: rapidFailures, activeDuration: ranFor)
            rapidFailures = attempt
            guard let delay = RestartPacing.delay(attempt: attempt) else {
                log("listening for \"Hey JT\" failed repeatedly; the talk keys still work")
                wait(for: .wakeWordFailed)
                return
            }
            log("listening for \"Hey JT\" failed; trying again")
            startListeningLater(after: delay)
        }
    }

    private func wait(for problem: VoiceProblem) {
        stopListen()
        waitingForRetry = true
        self.problem = problem
    }

    private func scheduleAccessCheck(remaining: Int) {
        accessTimer = nil
        guard remaining > 0, problem == .speechRecognitionDenied else { return }
        accessTimer = clock.schedule(after: Self.accessCheckInterval) { [weak self] in
            guard let self, self.problem == .speechRecognitionDenied else { return }
            self.retry()
            self.scheduleAccessCheck(remaining: remaining - 1)
        }
    }

    // MARK: - The wake's turn

    private func hearPhrase(endingAt triggerEnd: TimeInterval, commandHeard: Bool) {
        guard let listen else { return }
        let audio = listen.audio(from: Int((triggerEnd * Voice.sampleRate).rounded()))
        stopListen()
        handingOver = true
        let handoff = onHeard?(audio) ?? .ignored
        handingOver = false
        switch handoff {
        case .turnBegan:
            break
        case .voiceWoken:
            log("heard \"Hey JT\" while voice rests; woke voice")
            startListeningLater(after: Self.restartDelay)
            return
        case .ignored:
            log("heard \"Hey JT\" with no conversation to take it; ignored")
            startListeningLater(after: Self.restartDelay)
            return
        }
        log("heard \"Hey JT\"")
        let now = clock.now
        wakeTurn = WakeTurn(startedAt: now, lastHeard: now, speechHeard: commandHeard)
        scheduleTurnCheck()
    }

    private func scheduleTurnCheck() {
        turnTimer?.cancel()
        turnTimer = clock.schedule(after: Self.turnCheckInterval) { [weak self] in
            guard let self else { return }
            self.turnTimer = nil
            self.checkTurn()
        }
    }

    private func checkTurn() {
        guard let turn = wakeTurn else { return }
        let now = clock.now
        if now - turn.startedAt >= Self.turnLimit {
            endTurn(release: true)
            return
        }
        let quiet = turn.speechHeard ? Self.silenceAfterSpeech : Self.silenceWithoutSpeech
        if now - turn.lastHeard >= quiet {
            endTurn(release: turn.speechHeard)
            return
        }
        scheduleTurnCheck()
    }

    /// The talk keys' path closes the turn, which starts listening again.
    private func endTurn(release: Bool) {
        guard wakeTurn != nil else { return }
        stopWatchingTurn()
        log(release ? "the request after \"Hey JT\" ended" : "nothing followed \"Hey JT\"; taken back")
        onTurnEnd?(release)
    }

    private func stopWatchingTurn() {
        wakeTurn = nil
        turnTimer?.cancel()
        turnTimer = nil
    }

    /// The noise floor adapts quickly to quieter audio and slowly to louder audio; a frame well
    /// above it is speech.
    private func noteLevel(_ frame: RealtimeTalkAudioFrame) {
        let rms = Double(frame.rms)
        let alpha = rms < noiseFloorRMS ? 0.08 : 0.01
        noiseFloorRMS = max(1e-7, noiseFloorRMS + (rms - noiseFloorRMS) * alpha)
        let threshold = max(Self.minimumSpeechRMS, noiseFloorRMS * Self.speechAboveFloor)
        guard rms >= threshold else { return }
        wakeTurn?.lastHeard = clock.now
        wakeTurn?.speechHeard = true
    }

    // MARK: - A microphone that delivers only silence

    private func noteSilence(_ frame: RealtimeTalkAudioFrame) {
        guard Self.peak(of: frame.data) <= Self.silentPeak else {
            silentSamples = 0
            if problem == .microphoneSilent {
                log("the microphone hears again")
                problem = nil
            }
            return
        }
        silentSamples += frame.data.count / MemoryLayout<Int16>.size
        if silentSamples >= Int(Self.silentSeconds * Voice.sampleRate), problem != .microphoneSilent {
            log("the microphone delivers only silence")
            problem = .microphoneSilent
        }
    }

    private func scheduleFrameCheck(after delay: TimeInterval) {
        frameTimer?.cancel()
        frameTimer = clock.schedule(after: delay) { [weak self] in
            guard let self else { return }
            self.frameTimer = nil
            guard self.listen != nil, let lastFrameAt = self.lastFrameAt else { return }
            let quiet = self.clock.now - lastFrameAt
            guard quiet >= Self.silentSeconds else {
                self.scheduleFrameCheck(after: Self.silentSeconds - quiet)
                return
            }
            if self.problem != .microphoneSilent {
                log("the microphone delivers no audio")
                self.problem = .microphoneSilent
            }
            self.scheduleFrameCheck(after: Self.silentSeconds)
        }
    }

    private static func peak(of data: Data) -> Int {
        data.withUnsafeBytes { raw in
            raw.bindMemory(to: Int16.self).reduce(0) { max($0, Int(Int16(littleEndian: $1).magnitude)) }
        }
    }
}

private struct WakeTurn {
    let startedAt: TimeInterval
    var lastHeard: TimeInterval
    var speechHeard: Bool
}

/// One listen: what the engine was given, kept as far back as a turn can reach.
@MainActor
private struct Listen {
    let generation: UInt64
    let startedAt: TimeInterval
    private var frames: [(start: Int, frame: RealtimeTalkAudioFrame)] = []
    private var oldest = 0
    private var samples = 0

    init(generation: UInt64, startedAt: TimeInterval) {
        self.generation = generation
        self.startedAt = startedAt
    }

    mutating func append(_ frame: RealtimeTalkAudioFrame, keeping limit: Int) {
        frames.append((start: samples, frame: frame))
        samples += Self.sampleCount(frame)
        while oldest < frames.count, frames[oldest].start + Self.sampleCount(frames[oldest].frame) <= samples - limit {
            oldest += 1
        }
        if oldest > 1024, oldest * 2 > frames.count {
            frames.removeFirst(oldest)
            oldest = 0
        }
    }

    /// The kept audio from `sample` on; a frame the sample falls in is cut there.
    func audio(from sample: Int) -> [RealtimeTalkAudioFrame] {
        var audio: [RealtimeTalkAudioFrame] = []
        for (start, frame) in frames[oldest...] where start + Self.sampleCount(frame) > sample {
            guard start < sample else {
                audio.append(frame)
                continue
            }
            let skipped = sample - start
            let data = frame.data.subdata(
                in: (frame.data.startIndex + skipped * MemoryLayout<Int16>.size)..<frame.data.endIndex)
            audio.append(RealtimeTalkAudioFrame(
                data: data,
                timestampMs: frame.timestampMs + Double(skipped) / Voice.sampleRate * 1000,
                rms: Float(TalkAudioLevel.pcm16RMS(data))))
        }
        return audio
    }

    private static func sampleCount(_ frame: RealtimeTalkAudioFrame) -> Int {
        frame.data.count / MemoryLayout<Int16>.size
    }
}

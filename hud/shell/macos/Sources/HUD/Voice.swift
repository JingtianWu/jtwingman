import AVFoundation

/// Microphone capture and reply playback for one Realtime conversation, as 24 kHz mono PCM16.
/// In push to talk the wake word listens to the same capture between turns.
@MainActor
final class Voice {
    nonisolated static let sampleRate = 24_000.0

    private let conversationCapture: MacRealtimeTalkAudioCapture
    private let pushToTalkCapture: PushToTalkCapture
    private let requestMicrophoneAccess: (@escaping @Sendable (Bool) -> Void) -> Void
    private let wakeWord: WakeWordListener
    private(set) var inputMode: VoiceInputMode
    /// Push to talk forwards the microphone only while a turn is open: the talk keys are held,
    /// or the wake word began one.
    private var forwarding = false
    let playback: RealtimePCMPlayer
    private var onAudio: ((RealtimeTalkAudioFrame) -> Void)?
    /// Called on the main queue when reply playback starts and when it drains or is dropped.
    var onPlaybackActivity: ((Bool) -> Void)?
    /// Called where always listening's voice processing may have lowered other audio by itself.
    var onVoiceProcessingLowersOtherAudio: (@MainActor () -> Void)? {
        didSet { conversationCapture.onVoiceProcessingLowersOtherAudio = onVoiceProcessingLowersOtherAudio }
    }
    /// The wake word's turn as the talk keys' own actions: a press when "Hey JT" is heard, a
    /// release or take-back when its turn ends. Returns true when the press woke resting voice.
    var onWakeWordAction: ((VoiceShortcutAction) -> Bool)?
    /// Called on the main queue when what stops JT from hearing changes.
    var onProblem: ((VoiceProblem?) -> Void)?
    /// What stops JT from hearing: the microphone first, then the wake word.
    var problem: VoiceProblem? { captureProblem ?? wakeWord.problem }
    private var reportedProblem: VoiceProblem?
    private var captureProblem: VoiceProblem? {
        didSet { problemMayHaveChanged() }
    }
    private var captureReadyAt: Date?
    private var rapidCaptureRestartCount = 0
    private var captureRestartGeneration: UInt64 = 0
    private var captureRestartTask: Task<Void, Never>?

    /// `selectedInputUID` is the chosen microphone, nil for the system default.
    convenience init(inputMode: VoiceInputMode, selectedInputUID: @escaping @MainActor () -> String?) {
        let clock = SystemWakeWordClock()
        self.init(
            inputMode: inputMode,
            conversationCapture: MacRealtimeTalkAudioCapture(selectedInputUID: selectedInputUID),
            pushToTalkCapture: MacPushToTalkAudioCapture(selectedInputUID: selectedInputUID),
            playback: RealtimePCMPlayer(),
            requestMicrophoneAccess: { AVCaptureDevice.requestAccess(for: .audio, completionHandler: $0) },
            wakeWordEngine: AppleSpeechWakeWordEngine(
                speech: SystemSpeechRecognition(),
                clock: clock,
                locale: AppleSpeechWakeWordEngine.englishLocale(from: .current)),
            clock: clock)
    }

    /// Every part given, so tests can stand in for the microphone, the player and the engine.
    init(
        inputMode: VoiceInputMode,
        conversationCapture: MacRealtimeTalkAudioCapture,
        pushToTalkCapture: PushToTalkCapture,
        playback: RealtimePCMPlayer,
        requestMicrophoneAccess: @escaping (@escaping @Sendable (Bool) -> Void) -> Void,
        wakeWordEngine: WakeWordEngine,
        clock: WakeWordClock)
    {
        self.inputMode = inputMode
        self.conversationCapture = conversationCapture
        self.pushToTalkCapture = pushToTalkCapture
        self.playback = playback
        self.requestMicrophoneAccess = requestMicrophoneAccess
        wakeWord = WakeWordListener(engine: wakeWordEngine, clock: clock)
        playback.onActivity = { [weak self] active in self?.playbackActivityChanged(active) }
        pushToTalkCapture.onRunningChanged = { [weak self] running in
            if running { self?.wakeWord.captureRestarted() }
            self?.setPushToTalkRunning(running)
        }
        wakeWord.onHeard = { [weak self] audio in self?.wakeWordHeard(audio) ?? .ignored }
        wakeWord.onTurnEnd = { [weak self] release in
            _ = self?.onWakeWordAction?(release ? .pushToTalkUp : .pushToTalkAbort)
        }
        wakeWord.onProblem = { [weak self] _ in self?.problemMayHaveChanged() }
    }

    private var capture: VoiceCapture {
        inputMode == .pushToTalk ? pushToTalkCapture : conversationCapture
    }

    /// Switches the microphone to the other mode's capture; a running capture is replaced.
    func setInputMode(_ mode: VoiceInputMode) {
        guard mode != inputMode else { return }
        let wasCapturing = onAudio != nil
        capture.stop()
        setForwarding(false)
        setPushToTalkRunning(false)
        inputMode = mode
        guard wasCapturing else { return }
        resetCaptureRecoveryState()
        captureProblem = nil
        requestAccessAndStartCapture()
    }

    /// A turn opened or closed: the talk keys went down or up, or the wake word's turn began or
    /// ended.
    func setForwarding(_ forwarding: Bool) {
        self.forwarding = forwarding
        wakeWord.setTurnOpen(forwarding)
    }

    /// The setting: listen for "Hey JT" in push to talk.
    func setWakeWord(_ on: Bool) {
        wakeWord.setEnabled(on)
    }

    /// Try again after "Hey JT" failed.
    func retryWakeWord() {
        wakeWord.retry()
    }

    /// After Open Settings for Speech Recognition: tries it again each second for a minute.
    func watchForSpeechRecognitionAccess() {
        wakeWord.watchForAccess()
    }

    /// Starts capture once the user has granted the microphone. `onAudio` runs on the main queue.
    func start(onAudio: @escaping (RealtimeTalkAudioFrame) -> Void) {
        self.onAudio = onAudio
        resetCaptureRecoveryState()
        requestAccessAndStartCapture()
    }

    /// True from `start` until `stop`, also while the microphone is unavailable.
    var isCapturing: Bool { onAudio != nil }

    /// Tries a denied or failed microphone again; does nothing while it works or is restarting.
    func retry() {
        guard onAudio != nil, captureProblem == .microphoneDenied || captureProblem == .microphoneFailed else { return }
        resetCaptureRecoveryState()
        requestAccessAndStartCapture()
    }

    /// Another microphone was chosen: only the capture is rebuilt. A failed microphone is tried
    /// again; a pending restart picks up the new choice by itself.
    func inputSelectionDidChange() {
        guard onAudio != nil else { return }
        switch captureProblem {
        case .microphoneDenied, .microphoneRestarting:
            return
        case .microphoneFailed:
            retry()
        // A problem with "Hey JT" leaves the capture running.
        case nil, .speechRecognitionDenied, .wakeWordUnavailable, .wakeWordFailed, .microphoneSilent:
            log("microphone choice changed; rebuilding capture")
            capture.inputSelectionDidChange()
        }
    }

    func stop() {
        onAudio = nil
        setForwarding(false)
        setPushToTalkRunning(false)
        resetCaptureRecoveryState()
        capture.stop()
        stopPlayback()
        captureProblem = nil
    }

    private func requestAccessAndStartCapture() {
        let generation = captureRestartGeneration
        requestMicrophoneAccess { granted in
            Task { @MainActor in
                // A stop or another start since the request makes this answer stale.
                guard self.onAudio != nil, self.captureRestartGeneration == generation else { return }
                guard granted else {
                    log("microphone access was denied; typing still works")
                    self.captureProblem = .microphoneDenied
                    return
                }
                self.startCapture()
            }
        }
    }

    func stopPlayback() { playback.interrupt() }

    private func startCapture() {
        guard onAudio != nil else { return }
        do {
            try capture.start(
                targetSampleRate: Voice.sampleRate,
                onAudio: { [weak self] frame in
                    Task { @MainActor [weak self] in self?.deliver(frame) }
                },
                onFailure: { [weak self] message in self?.handleCaptureFailure(message) })
            captureReadyAt = Date()
            captureProblem = nil
            if inputMode == .pushToTalk {
                // A new capture: the wake word listens afresh.
                wakeWord.captureRestarted()
                setPushToTalkRunning(true)
            }
        } catch {
            handleCaptureFailure(error.localizedDescription)
        }
    }

    private func deliver(_ frame: RealtimeTalkAudioFrame) {
        guard let onAudio else { return }
        switch inputMode {
        case .pushToTalk:
            // Between turns the microphone's audio stays on the Mac, heard only by the wake word.
            guard forwarding else {
                wakeWord.receive(frame)
                return
            }
            wakeWord.receiveTurnAudio(frame)
        case .alwaysListening:
            if playback.active, conversationCapture.suppressesInputDuringOutput { return }
        }
        onAudio(frame)
    }

    /// The wake word heard "Hey JT": the talk keys' press begins the turn, then the audio from
    /// the phrase's end goes before the live audio. While voice rests the press only wakes it.
    private func wakeWordHeard(_ audio: [RealtimeTalkAudioFrame]) -> WakeWordHandoff {
        guard inputMode == .pushToTalk, let onAudio else { return .ignored }
        let woke = onWakeWordAction?(.pushToTalkDown) ?? false
        guard forwarding else { return woke ? .voiceWoken : .ignored }
        audio.forEach(onAudio)
        return .turnBegan
    }

    private func playbackActivityChanged(_ active: Bool) {
        wakeWord.setPlaying(active)
        onPlaybackActivity?(active)
    }

    /// The wake word listens only while push to talk's capture runs.
    private func setPushToTalkRunning(_ running: Bool) {
        wakeWord.setAvailable(running)
    }

    private func problemMayHaveChanged() {
        let problem = self.problem
        guard problem != reportedProblem else { return }
        reportedProblem = problem
        onProblem?(problem)
    }

    /// The conversation stays open: only the capture is started again.
    private func handleCaptureFailure(_ message: String) {
        guard onAudio != nil else { return }
        log("microphone capture failed: \(message)")
        setPushToTalkRunning(false)
        let activeDuration = captureReadyAt.map { Date().timeIntervalSince($0) } ?? 0
        captureReadyAt = nil
        let attempt = RestartPacing.attempt(
            previousRapidFailures: rapidCaptureRestartCount, activeDuration: activeDuration)
        rapidCaptureRestartCount = attempt
        guard let delay = RestartPacing.delay(attempt: attempt) else {
            log("microphone capture failed repeatedly; typing still works")
            captureProblem = .microphoneFailed
            return
        }
        captureProblem = .microphoneRestarting
        captureRestartGeneration &+= 1
        let generation = captureRestartGeneration
        captureRestartTask?.cancel()
        captureRestartTask = Task { [weak self] in
            do {
                try await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            } catch {
                return
            }
            guard let self, self.captureRestartGeneration == generation else { return }
            self.captureRestartTask = nil
            self.startCapture()
        }
    }

    private func resetCaptureRecoveryState() {
        captureRestartGeneration &+= 1
        captureRestartTask?.cancel()
        captureRestartTask = nil
        captureReadyAt = nil
        rapidCaptureRestartCount = 0
    }
}

func log(_ message: String) {
    FileHandle.standardError.write(Data("HUD: \(message)\n".utf8))
}

import AVFoundation
import Foundation
import Speech

/// How a wake-word request to Apple's recognizer is set up: on this Mac only, or not at all.
enum SpeechRecognitionRequestPolicy {
    enum PolicyError: LocalizedError, Equatable {
        case onDeviceRecognitionUnavailable

        var errorDescription: String? {
            switch self {
            case .onDeviceRecognitionUnavailable:
                "On-device speech recognition is unavailable for this language on this Mac."
            }
        }
    }

    static func configurePassiveVoiceWake(
        _ request: SFSpeechAudioBufferRecognitionRequest,
        supportsOnDeviceRecognition: Bool) throws
    {
        guard supportsOnDeviceRecognition else {
            throw PolicyError.onDeviceRecognitionUnavailable
        }
        request.shouldReportPartialResults = true
        request.taskHint = .dictation
        request.requiresOnDeviceRecognition = true
    }
}

/// One update of a recognition: the transcript so far, its words' times, and whether it is final.
struct WakeWordRecognition: Equatable {
    let transcript: String
    let segments: [WakeWordSegment]
    let isFinal: Bool
}

/// What the Apple engine asks of the Speech framework, so tests can stand in for it.
@MainActor
protocol SpeechRecognitionService: AnyObject {
    var authorizationStatus: SFSpeechRecognizerAuthorizationStatus { get }
    /// Asks the user when they haven't decided; `done` runs on the main actor.
    func requestAuthorization(_ done: @escaping @MainActor (SFSpeechRecognizerAuthorizationStatus) -> Void)
    /// A recognizer for `locale`, or nil when the language has none.
    func recognizer(for locale: Locale) -> SpeechRecognizer?
}

@MainActor
protocol SpeechRecognizer: AnyObject {
    var supportsOnDeviceRecognition: Bool { get }
    var isAvailable: Bool { get }
    /// Recognizes the request's audio; updates arrive on the main actor until the task is
    /// cancelled.
    func recognize(
        _ request: SFSpeechAudioBufferRecognitionRequest,
        update: @escaping @MainActor (WakeWordRecognition?, Error?) -> Void) -> SpeechRecognitionTask
}

protocol SpeechRecognitionTask: AnyObject {
    func cancel()
}

extension SFSpeechRecognitionTask: SpeechRecognitionTask {}

/// The Speech framework itself.
@MainActor
final class SystemSpeechRecognition: SpeechRecognitionService {
    var authorizationStatus: SFSpeechRecognizerAuthorizationStatus {
        SFSpeechRecognizer.authorizationStatus()
    }

    func requestAuthorization(_ done: @escaping @MainActor (SFSpeechRecognizerAuthorizationStatus) -> Void) {
        SFSpeechRecognizer.requestAuthorization { status in
            Task { @MainActor in done(status) }
        }
    }

    func recognizer(for locale: Locale) -> SpeechRecognizer? {
        SFSpeechRecognizer(locale: locale).map(SystemSpeechRecognizer.init)
    }
}

@MainActor
private final class SystemSpeechRecognizer: SpeechRecognizer {
    private let recognizer: SFSpeechRecognizer

    init(_ recognizer: SFSpeechRecognizer) {
        self.recognizer = recognizer
    }

    var supportsOnDeviceRecognition: Bool { recognizer.supportsOnDeviceRecognition }
    var isAvailable: Bool { recognizer.isAvailable }

    func recognize(
        _ request: SFSpeechAudioBufferRecognitionRequest,
        update: @escaping @MainActor (WakeWordRecognition?, Error?) -> Void) -> SpeechRecognitionTask
    {
        recognizer.recognitionTask(with: request) { result, error in
            let recognition = result.map { result in
                let transcript = result.bestTranscription.formattedString
                return WakeWordRecognition(
                    transcript: transcript,
                    segments: WakeWordSpeechSegments.from(transcription: result.bestTranscription, transcript: transcript),
                    isFinal: result.isFinal)
            }
            Task { @MainActor in update(recognition, error) }
        }
    }
}

/// Hears "Hey JT" with Apple's speech recognizer, on this Mac only: it refuses to listen unless
/// recognition stays on the Mac. The phrase counts when a pause follows it before the next
/// word; when the words carry no such pause, the transcript's text decides once the speaker
/// pauses or the result is final.
@MainActor
final class AppleSpeechWakeWordEngine: WakeWordEngine {
    /// "Hey JT" as the recognizer may write it.
    nonisolated static let triggers = ["hey jt", "hey j t", "hey jay tee"]
    /// The phrase alone counts once no new words came for this long.
    static let triggerPauseWindow: TimeInterval = 0.55
    /// Words after the phrase without a pause count once no new words came for this long.
    static let preDetectSilenceWindow: TimeInterval = 1

    private let speech: SpeechRecognitionService
    private let clock: WakeWordClock
    private let locale: Locale
    /// Made once and kept, so the system's speech service isn't given a new one each listen.
    private var recognizer: SpeechRecognizer?
    private let format = AVAudioFormat(standardFormatWithSampleRate: Voice.sampleRate, channels: 1)

    private var report: (@MainActor (WakeWordEngineEvent) -> Void)?
    /// Drops updates and answers that arrive for a stopped listen.
    private var generation: UInt64 = 0
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SpeechRecognitionTask?
    /// Samples of the listen so far, and how many came before the recognizer took its audio.
    private var samples = 0
    private var requestStart = 0
    private var lastTranscript: String?
    private var lastTranscriptAt: TimeInterval?
    /// Seconds into the listen when a transcript first held the phrase.
    private var phraseSeenAt: TimeInterval?
    private var checkTimer: WakeWordTimer?

    init(speech: SpeechRecognitionService, clock: WakeWordClock, locale: Locale) {
        self.speech = speech
        self.clock = clock
        self.locale = locale
    }

    /// JT speaks English: the user's English, or American English for any other language.
    nonisolated static func englishLocale(from current: Locale) -> Locale {
        current.language.languageCode?.identifier == "en" ? current : Locale(identifier: "en-US")
    }

    func start(report: @escaping @MainActor (WakeWordEngineEvent) -> Void) {
        stop()
        self.report = report
        samples = 0
        requestStart = 0
        lastTranscript = nil
        lastTranscriptAt = nil
        phraseSeenAt = nil
        switch speech.authorizationStatus {
        case .authorized:
            recognize()
        case .notDetermined:
            let generation = self.generation
            speech.requestAuthorization { [weak self] status in
                guard let self, self.generation == generation, self.report != nil else { return }
                if status == .authorized {
                    self.recognize()
                } else {
                    self.send(.notAllowed)
                }
            }
        case .denied, .restricted:
            send(.notAllowed)
        @unknown default:
            send(.notAllowed)
        }
    }

    func append(_ frame: RealtimeTalkAudioFrame) {
        guard report != nil else { return }
        samples += frame.data.count / MemoryLayout<Int16>.size
        guard let request, let format, let buffer = Self.buffer(from: frame, format: format) else { return }
        request.append(buffer)
    }

    func stop() {
        generation &+= 1
        report = nil
        checkTimer?.cancel()
        checkTimer = nil
        task?.cancel()
        task = nil
        request?.endAudio()
        request = nil
    }

    /// Push to talk's PCM16 as the float audio the recognizer takes.
    static func buffer(from frame: RealtimeTalkAudioFrame, format: AVAudioFormat) -> AVAudioPCMBuffer? {
        let count = frame.data.count / MemoryLayout<Int16>.size
        guard count > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
              let channel = buffer.floatChannelData?[0]
        else { return nil }
        buffer.frameLength = AVAudioFrameCount(count)
        frame.data.withUnsafeBytes { raw in
            let samples = raw.bindMemory(to: Int16.self)
            for index in 0..<count {
                channel[index] = Float(Int16(littleEndian: samples[index])) / Float(Int16.max)
            }
        }
        return buffer
    }

    private func recognize() {
        if recognizer == nil { recognizer = speech.recognizer(for: locale) }
        guard let recognizer else {
            send(.notOnDevice)
            return
        }
        let request = SFSpeechAudioBufferRecognitionRequest()
        do {
            try SpeechRecognitionRequestPolicy.configurePassiveVoiceWake(
                request, supportsOnDeviceRecognition: recognizer.supportsOnDeviceRecognition)
        } catch {
            send(.notOnDevice)
            return
        }
        guard recognizer.isAvailable else {
            log("the speech recognizer is unavailable")
            send(.ended(failed: true))
            return
        }
        self.request = request
        requestStart = samples
        let generation = self.generation
        task = recognizer.recognize(request) { [weak self] recognition, error in
            guard let self, self.generation == generation else { return }
            self.handle(recognition, error: error)
        }
    }

    private func handle(_ recognition: WakeWordRecognition?, error: Error?) {
        if let error {
            log("speech recognition stopped: \(error.localizedDescription)")
        }
        if let recognition, hear(recognition, error: error) { return }
        if error != nil {
            send(.ended(failed: true))
        } else if recognition?.isFinal == true {
            send(.ended(failed: false))
        }
    }

    /// Reports the phrase if this update shows it; true when it did.
    private func hear(_ recognition: WakeWordRecognition, error: Error?) -> Bool {
        let transcript = recognition.transcript
        if !transcript.isEmpty {
            lastTranscript = transcript
            lastTranscriptAt = clock.now
            if phraseSeenAt == nil, WakeWordGate.matchesTextOnly(text: transcript, triggers: Self.triggers) {
                phraseSeenAt = Double(samples) / Voice.sampleRate
            }
        }
        let config = WakeWordGateConfig(triggers: Self.triggers)
        if let match = WakeWordGate.match(transcript: transcript, segments: recognition.segments, config: config) {
            send(.heard(triggerEnd: Double(requestStart) / Voice.sampleRate + match.triggerEndTime, commandHeard: true))
            return true
        }
        if recognition.isFinal {
            // No newer words will come to wait for.
            if WakeWordText.textOnlyFallbackMatch(transcript: transcript, triggers: Self.triggers, config: config) != nil {
                heardWithoutPause(recognition.segments, commandHeard: true)
                return true
            }
            if WakeWordText.isTriggerOnly(transcript: transcript, triggers: Self.triggers) {
                heardWithoutPause(recognition.segments, commandHeard: false)
                return true
            }
            return false
        }
        guard !transcript.isEmpty, error == nil else { return false }
        let triggerOnly = WakeWordText.isTriggerOnly(transcript: transcript, triggers: Self.triggers)
        scheduleCheck(
            after: triggerOnly ? Self.triggerPauseWindow : Self.preDetectSilenceWindow,
            triggerOnly: triggerOnly,
            segments: recognition.segments)
        return false
    }

    /// Once no newer words came, the phrase alone, or the phrase and words after it, counts.
    private func scheduleCheck(after delay: TimeInterval, triggerOnly: Bool, segments: [WakeWordSegment]) {
        checkTimer?.cancel()
        let seen = lastTranscript
        let seenAt = lastTranscriptAt
        checkTimer = clock.schedule(after: delay) { [weak self] in
            guard let self, self.report != nil, let seen, self.lastTranscript == seen,
                  self.lastTranscriptAt == seenAt
            else { return }
            self.checkTimer = nil
            if triggerOnly {
                guard WakeWordText.isTriggerOnly(transcript: seen, triggers: Self.triggers) else { return }
                self.heardWithoutPause(segments, commandHeard: false)
            } else {
                let config = WakeWordGateConfig(triggers: Self.triggers)
                guard WakeWordText.textOnlyFallbackMatch(transcript: seen, triggers: Self.triggers, config: config)
                    != nil
                else { return }
                self.heardWithoutPause(segments, commandHeard: true)
            }
        }
    }

    /// The phrase ended where its last word ended; without word times, by when a transcript
    /// first held it.
    private func heardWithoutPause(_ segments: [WakeWordSegment], commandHeard: Bool) {
        let triggerEnd = WakeWordGate.triggerEnd(segments: segments, triggers: Self.triggers)
            .map { Double(requestStart) / Voice.sampleRate + $0 }
            ?? phraseSeenAt
            ?? Double(samples) / Voice.sampleRate
        send(.heard(triggerEnd: triggerEnd, commandHeard: commandHeard))
    }

    private func send(_ event: WakeWordEngineEvent) {
        report?(event)
    }
}

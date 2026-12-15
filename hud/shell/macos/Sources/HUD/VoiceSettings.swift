import Foundation

/// How the user talks to JT. Raw values are what the page and the backend use.
enum VoiceInputMode: String, Codable, Equatable {
    case pushToTalk
    case alwaysListening
}

/// The user's voice choices. The shell keeps them because it owns the microphone.
@MainActor
final class VoiceSettings {
    private static let microphoneIDKey = "jt.voiceMicrophoneID"
    private static let microphoneNameKey = "jt.voiceMicrophoneName"
    private static let inputModeKey = "jt.voiceInputMode"
    private static let wakeWordKey = "jt.voiceWakeWord"
    private static let captionsKey = "jt.voiceCaptions"
    private static let drawingSoundsKey = "jt.drawingSounds"

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// The chosen microphone's device UID; empty for System Default or when none is chosen yet.
    var microphoneID: String {
        self.defaults.string(forKey: Self.microphoneIDKey) ?? ""
    }

    /// The chosen microphone's name when it was chosen, shown while it is disconnected.
    var microphoneName: String {
        self.defaults.string(forKey: Self.microphoneNameKey) ?? ""
    }

    /// The microphone JT listens to: the chosen one, or until one is chosen the Mac's own
    /// microphone, so a headset's microphone never takes over by default. Nil is the system
    /// default, which follows macOS's input.
    func listeningMicrophoneUID(builtIn: String?) -> String? {
        guard let chosen = self.defaults.string(forKey: Self.microphoneIDKey) else { return builtIn }
        return chosen.isEmpty ? nil : chosen
    }

    /// Push to talk until the user chooses otherwise.
    var inputMode: VoiceInputMode {
        get {
            self.defaults.string(forKey: Self.inputModeKey).flatMap(VoiceInputMode.init(rawValue:))
                ?? .pushToTalk
        }
        set { self.defaults.set(newValue.rawValue, forKey: Self.inputModeKey) }
    }

    /// Listen for "Hey JT" in push to talk; off until the user turns it on.
    var wakeWord: Bool {
        get { self.defaults.bool(forKey: Self.wakeWordKey) }
        set { self.defaults.set(newValue, forKey: Self.wakeWordKey) }
    }

    /// Show what JT says as text while it is said; on until the user turns it off.
    var captions: Bool {
        get { self.defaults.object(forKey: Self.captionsKey) as? Bool ?? true }
        set { self.defaults.set(newValue, forKey: Self.captionsKey) }
    }

    /// Quiet sounds while JT draws; on until the user turns them off.
    var drawingSounds: Bool {
        get { self.defaults.object(forKey: Self.drawingSoundsKey) as? Bool ?? true }
        set { self.defaults.set(newValue, forKey: Self.drawingSoundsKey) }
    }

    /// Chooses a microphone, or the system default for nil. Returns false for a device that is
    /// not an available microphone, which leaves the choice unchanged.
    func selectMicrophone(_ id: String?, from devices: [AudioInputDeviceDescriptor]) -> Bool {
        guard let id, !id.isEmpty else {
            self.defaults.set("", forKey: Self.microphoneNameKey)
            self.defaults.set("", forKey: Self.microphoneIDKey)
            return true
        }
        guard let device = devices.first(where: { $0.uid == id }) else { return false }
        self.defaults.set(device.name, forKey: Self.microphoneNameKey)
        self.defaults.set(device.uid, forKey: Self.microphoneIDKey)
        return true
    }
}

/// What stops JT from hearing, as the page shows it.
enum VoiceProblem: String, Encodable {
    case microphoneDenied = "microphone-denied"
    case microphoneRestarting = "microphone-restarting"
    case microphoneFailed = "microphone-failed"
    /// Speech Recognition isn't allowed, so JT can't listen for "Hey JT".
    case speechRecognitionDenied = "speech-recognition-denied"
    /// Speech can't be recognized on this Mac itself, so JT doesn't listen for "Hey JT".
    case wakeWordUnavailable = "wake-word-unavailable"
    /// Listening for "Hey JT" failed again and again.
    case wakeWordFailed = "wake-word-failed"
    /// The microphone delivers only silence, so JT can't hear "Hey JT".
    case microphoneSilent = "microphone-silent"

    /// Only what stops the talk keys and Always Listening shows on the bars. A short restart
    /// is not shown, so they do not flicker, and neither is a problem with "Hey JT", since the
    /// talk keys still work.
    var stopsHearing: Bool {
        switch self {
        case .microphoneDenied, .microphoneFailed:
            return true
        case .microphoneRestarting, .speechRecognitionDenied, .wakeWordUnavailable, .wakeWordFailed,
             .microphoneSilent:
            return false
        }
    }
}

/// The voice settings and problem the page shows.
struct VoiceSnapshot: Encodable {
    struct Device: Codable, Equatable {
        let id: String
        let name: String
    }

    struct Microphone: Encodable {
        /// Nil is the system default.
        let selectedId: String?
        let selectedName: String?
        let devices: [Device]

        // The page reads a missing choice as null, so nil is written out, not left out.
        func encode(to encoder: Encoder) throws {
            var container = encoder.container(keyedBy: CodingKeys.self)
            try container.encode(selectedId, forKey: .selectedId)
            try container.encode(selectedName, forKey: .selectedName)
            try container.encode(devices, forKey: .devices)
        }

        private enum CodingKeys: String, CodingKey {
            case selectedId, selectedName, devices
        }
    }

    let microphone: Microphone
    let problem: VoiceProblem?
    let inputMode: VoiceInputMode
    /// Listen for "Hey JT".
    let wakeWord: Bool
    /// Show what JT says as text.
    let captions: Bool
    /// Quiet sounds while JT draws.
    let drawingSounds: Bool
    /// macOS denied the key watcher, so the talk and stop keys cannot work.
    let keyboardAccessDenied: Bool

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(microphone, forKey: .microphone)
        try container.encode(problem, forKey: .problem)
        try container.encode(inputMode, forKey: .inputMode)
        try container.encode(wakeWord, forKey: .wakeWord)
        try container.encode(captions, forKey: .captions)
        try container.encode(drawingSounds, forKey: .drawingSounds)
        try container.encode(keyboardAccessDenied, forKey: .keyboardAccessDenied)
    }

    private enum CodingKeys: String, CodingKey {
        case microphone, problem, inputMode, wakeWord, captions, drawingSounds, keyboardAccessDenied
    }

    @MainActor
    init(
        settings: VoiceSettings,
        devices: [AudioInputDeviceDescriptor],
        problem: VoiceProblem?,
        keyboardAccessDenied: Bool = false,
        builtInMicrophoneID: String? = nil)
    {
        let selectedID = settings.listeningMicrophoneUID(builtIn: builtInMicrophoneID)
        // A chosen microphone keeps the name it was chosen with, shown while it is disconnected.
        let selectedName = selectedID == settings.microphoneID
            ? settings.microphoneName
            : devices.first { $0.uid == selectedID }?.name
        self.microphone = Microphone(
            selectedId: selectedID,
            selectedName: selectedName.flatMap { $0.isEmpty ? nil : $0 },
            devices: devices.map { Device(id: $0.uid, name: $0.name) })
        self.problem = problem
        self.inputMode = settings.inputMode
        self.wakeWord = settings.wakeWord
        self.captions = settings.captions
        self.drawingSounds = settings.drawingSounds
        self.keyboardAccessDenied = keyboardAccessDenied
    }
}

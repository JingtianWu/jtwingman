import AppKit
import CoreAudio
import Foundation
import OSLog

/// The microphone capture Voice runs: voice-processing capture for always listening, a plain
/// input unit for push to talk.
@MainActor
protocol VoiceCapture: AnyObject {
    func start(
        targetSampleRate: Double,
        onAudio: @escaping @Sendable (RealtimeTalkAudioFrame) -> Void,
        onFailure: @escaping @MainActor (String) -> Void) throws
    func inputSelectionDidChange()
    func stop()
}

extension MacRealtimeTalkAudioCapture: VoiceCapture {}

/// Push to talk's capture, which also says when it stops by itself for sleep and when it was
/// built again, so the wake word listening to it can pause and start afresh.
@MainActor
protocol PushToTalkCapture: VoiceCapture {
    var onRunningChanged: (@MainActor (Bool) -> Void)? { get set }
}

/// Push-to-talk capture: keeps a plain input unit running on the chosen microphone, without
/// voice processing, so the headset stays at full quality and nothing is lowered. The unit
/// is rebuilt when the microphones or their format change and around sleep.
@MainActor
final class MacPushToTalkAudioCapture: PushToTalkCapture {
    private let logger = Logger(subsystem: "jtwingman.hud", category: "talk.push-to-talk.capture")
    private let selectedInputUID: @MainActor () -> String?
    private var stream: MicrophoneStream?
    private var activeResolution: AudioInputDeviceResolution?
    private var deviceObserver: AudioInputDeviceObserver?
    private var sleepObservers: [NSObjectProtocol] = []
    private var targetSampleRate: Double?
    private var onAudio: (@Sendable (RealtimeTalkAudioFrame) -> Void)?
    private var onFailure: (@MainActor (String) -> Void)?
    var onRunningChanged: (@MainActor (Bool) -> Void)?

    init(selectedInputUID: @escaping @MainActor () -> String?) {
        self.selectedInputUID = selectedInputUID
    }

    func start(
        targetSampleRate: Double,
        onAudio: @escaping @Sendable (RealtimeTalkAudioFrame) -> Void,
        onFailure: @escaping @MainActor (String) -> Void) throws
    {
        stop()
        self.targetSampleRate = targetSampleRate
        self.onAudio = onAudio
        self.onFailure = onFailure
        do {
            try startStream()
        } catch {
            stop()
            throw error
        }
        startObservers()
    }

    func inputSelectionDidChange() {
        rebuild(reason: "microphone choice changed")
    }

    func stop() {
        deviceObserver?.stop()
        deviceObserver = nil
        let center = NSWorkspace.shared.notificationCenter
        sleepObservers.forEach(center.removeObserver)
        sleepObservers = []
        stream?.teardown()
        stream = nil
        activeResolution = nil
        targetSampleRate = nil
        onAudio = nil
        onFailure = nil
    }

    private func startStream() throws {
        guard let targetSampleRate, let onAudio else { return }
        let resolution = AudioInputDeviceObserver.resolveSelection(selectedInputUID())
        guard let uid = resolution.resolvedUID,
              let deviceID = AudioInputDeviceObserver.inputDeviceID(forUID: uid)
        else {
            throw MicrophoneStreamError.deviceNotAvailable
        }
        let stream = MicrophoneStream(targetSampleRate: targetSampleRate)
        stream.onInterrupted = { [weak self] in self?.rebuild(reason: "microphone format changed") }
        try stream.start(deviceID: deviceID, onAudio: onAudio)
        self.stream = stream
        activeResolution = resolution
    }

    private func startObservers() {
        let observer = AudioInputDeviceObserver()
        observer.start { [weak self] in
            Task { @MainActor [weak self] in self?.devicesDidChange() }
        }
        deviceObserver = observer
        let center = NSWorkspace.shared.notificationCenter
        sleepObservers = [
            center.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, self.onAudio != nil else { return }
                    self.logger.info("push-to-talk capture released for sleep")
                    self.stream?.teardown()
                    self.stream = nil
                    self.activeResolution = nil
                    self.onRunningChanged?(false)
                }
            },
            center.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.rebuild(reason: "system woke") }
            },
        ]
    }

    private func devicesDidChange() {
        // While released for sleep there is no stream; waking rebuilds it.
        guard onAudio != nil, stream != nil else { return }
        let desired = AudioInputDeviceObserver.resolveSelection(selectedInputUID())
        guard desired != activeResolution ||
            activeResolution?.shouldRestart(
                availableUIDs: AudioInputDeviceObserver.aliveInputDeviceUIDs(),
                defaultUID: AudioInputDeviceObserver.defaultInputDeviceUID()) == true
        else { return }
        rebuild(reason: "microphones changed")
    }

    private func rebuild(reason: String) {
        guard onAudio != nil else { return }
        logger.info("push-to-talk capture rebuilt: \(reason, privacy: .public)")
        stream?.teardown()
        stream = nil
        activeResolution = nil
        do {
            try startStream()
            onRunningChanged?(true)
        } catch {
            let onFailure = self.onFailure
            stop()
            onFailure?("push-to-talk microphone became unavailable: \(error.localizedDescription)")
        }
    }
}

import CoreAudio
import Foundation

/// JT lowers other audio for an exchange, in both voice modes, and at no other time. Only voice
/// starts one: the user starting to speak (the talk-key press, or speech the voice detector hears
/// in always listening) or JT's audio starting. It lasts through the wait, any tool work and the
/// follow-up reply, until JT's reply has finished playing; it ends at once after a discard, a
/// stop, a turn with no speech, or a reply without audio. Everything else, a typed request, a
/// pending reply or tool work, only continues an exchange that is on.
struct VoiceDuckingState: Equatable {
    enum Event: Equatable {
        case talkPressed
        case talkReleased
        case talkDiscarded
        case stopPressed
        /// Always listening: the voice detector heard the user start and stop speaking.
        case speechStarted
        case speechStopped
        /// The user sent a typed message that asks for a reply.
        case textRequestSent
        /// The backend resolved a turn; `replyRequested` is false when nothing will answer it.
        case turnEnded(replyRequested: Bool)
        /// A reply finished; `toolCall`: a tool call whose result gets a reply.
        case responseDone(toolCall: Bool)
        case responseCancelled
        case playback(active: Bool)
        case sessionEnded
    }

    private(set) var held = false
    private(set) var awaitingReply = false
    /// Audio has started, but the backend has not yet ended that reply.
    private(set) var replyPending = false
    private(set) var toolPending = false
    private(set) var playing = false

    var lowered: Bool { held || awaitingReply || replyPending || toolPending || playing }

    mutating func apply(_ event: Event) {
        let inExchange = lowered
        switch event {
        case .talkPressed, .speechStarted:
            held = true
        case .talkReleased, .speechStopped:
            // Until the reply is done or the backend says none follows, so the music does not swell.
            held = false
            awaitingReply = inExchange
        case .textRequestSent:
            if inExchange { awaitingReply = true }
        case .talkDiscarded, .stopPressed:
            held = false
            awaitingReply = false
            replyPending = false
            toolPending = false
        case .turnEnded(let replyRequested):
            // A newer press keeps `held`; only the wait for this turn's reply changes.
            awaitingReply = replyRequested && inExchange
        case .responseDone(let toolCall):
            // Speech plays before its reply is done, so playback keeps the music lowered.
            // An input received since that speech started waits for its own reply.
            if !replyPending { awaitingReply = false }
            replyPending = false
            toolPending = toolCall && inExchange
        case .responseCancelled:
            // Cancelling the old reply does not end the wait for the input that replaced it.
            replyPending = false
            toolPending = false
        case .playback(let active):
            // Audio arrives before its reply is done: the reply keeps other audio lowered until it
            // is done, across gaps in its queued audio, and it answers the request that was waiting.
            if active {
                awaitingReply = false
                replyPending = true
            }
            playing = active
        case .sessionEnded:
            self = VoiceDuckingState()
        }
    }
}

/// Lowers and restores other audio on the current output device with CoreAudio's `AudioDeviceDuck`.
/// The call is looked up at run time, and JT simply does not lower audio if it is missing.
@MainActor
final class OtherAudioDucking {
    typealias Duck = (AudioDeviceID, Float32, Float32) -> Void

    /// How loud other audio stays while JT and the user talk, as a share of its own level.
    static let loweredLevel: Float32 = 0.25
    static let lowerRampSeconds: Float32 = 0.5
    static let restoreRampSeconds: Float32 = 0.5

    private let duck: Duck?
    private let outputDevice: () -> AudioDeviceID?
    private var loweredDevice: AudioDeviceID?

    init(duck: Duck? = OtherAudioDucking.systemDuck(), outputDevice: @escaping () -> AudioDeviceID? = OtherAudioDucking.defaultOutputDevice) {
        self.duck = duck
        self.outputDevice = outputDevice
        // A previous run may have stopped while lowered.
        if let device = outputDevice() {
            duck?(device, 1.0, 0)
        }
    }

    func set(lowered: Bool) {
        if lowered {
            let device = outputDevice()
            guard device != loweredDevice else { return }
            restore()
            guard let device else { return }
            duck?(device, Self.loweredLevel, Self.lowerRampSeconds)
            loweredDevice = device
        } else {
            restore()
        }
    }

    /// False when `AudioDeviceDuck` is missing and JT never lowers other audio.
    var canLower: Bool { duck != nil }

    /// The output device changed: the lowering moves with it.
    func outputDeviceChanged() {
        guard loweredDevice != nil else { return }
        set(lowered: true)
    }

    /// Something else, voice processing, may have lowered other audio: JT's own level applies
    /// again at once, full when nothing is lowered.
    func reapply() {
        guard let device = outputDevice() else { return }
        guard let lowered = loweredDevice else {
            duck?(device, 1.0, 0)
            return
        }
        if lowered != device {
            duck?(lowered, 1.0, Self.restoreRampSeconds)
        }
        duck?(device, Self.loweredLevel, 0)
        loweredDevice = device
    }

    func restore() {
        guard let device = loweredDevice else { return }
        duck?(device, 1.0, Self.restoreRampSeconds)
        loweredDevice = nil
    }

    nonisolated static func systemDuck() -> Duck? {
        typealias Function = @convention(c) (AudioDeviceID, Float32, UnsafePointer<AudioTimeStamp>?, Float32) -> OSStatus
        guard let framework = dlopen("/System/Library/Frameworks/CoreAudio.framework/CoreAudio", RTLD_NOW),
              let symbol = dlsym(framework, "AudioDeviceDuck")
        else {
            log("AudioDeviceDuck is unavailable; other audio will not be lowered")
            return nil
        }
        let function = unsafeBitCast(symbol, to: Function.self)
        return { device, level, ramp in
            let status = function(device, level, nil, ramp)
            if status != noErr { log("AudioDeviceDuck failed: \(status)") }
        }
    }

    nonisolated static func defaultOutputDevice() -> AudioDeviceID? {
        var id = AudioDeviceID(0)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain)
        let status = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size, &id)
        return status == noErr && id != 0 ? id : nil
    }
}

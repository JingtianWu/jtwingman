import Foundation

/// A push-to-talk key action for the backend, as `thread/voice/voiceTurn` names it.
enum VoiceTurnAction: String {
    case begin
    case end
    case discard
    case stop
}

/// What the key handling needs from the app: the voice session, the microphone, the
/// backend, the bars and the ducking.
@MainActor
protocol PushToTalkHost: AnyObject {
    /// The mode the microphone and the voice session are in now.
    var activeInputMode: VoiceInputMode { get }
    /// The conversation with a live voice session, if any.
    var liveThreadId: String? { get }
    /// The conversation voice is on for, connected or reconnecting.
    var voiceThreadId: String? { get }
    /// Voice rests after the provider ended its session for idleness.
    var voiceRests: Bool { get }
    /// Starts voice again after a rest.
    func wakeVoice()
    func stopPlayback()
    func setForwarding(_ forwarding: Bool)
    func sendVoiceTurn(_ action: VoiceTurnAction, threadId: String)
    /// Moves the microphone and a live voice session to another mode.
    func switchInputMode(to mode: VoiceInputMode)
    func updateDucking(_ event: VoiceDuckingState.Event)
    func observe(_ event: HudEvent)
}

/// Turns the talk and stop keys, and the backend's turn results, into requests, bars and
/// ducking. A mode change chosen while the talk keys are held waits for their release, so
/// the turn is always ended first.
@MainActor
final class PushToTalkTurns {
    private weak var host: PushToTalkHost?
    /// The conversation of the turn begun and not yet ended or discarded.
    private var openTurnThreadId: String?
    private var pendingInputMode: VoiceInputMode?

    /// A turn was begun and not yet ended or discarded.
    var turnOpen: Bool { openTurnThreadId != nil }

    init(host: PushToTalkHost) {
        self.host = host
    }

    /// Returns true when the action woke resting voice.
    @discardableResult
    func handle(_ action: VoiceShortcutAction) -> Bool {
        guard let host else { return false }
        // While voice rests the press, or the wake word, only wakes it, in either mode: the user
        // talks once it is back.
        if action == .pushToTalkDown, host.liveThreadId == nil, host.voiceRests, !turnOpen {
            host.wakeVoice()
            return true
        }
        act(action, host)
        return false
    }

    private func act(_ action: VoiceShortcutAction, _ host: PushToTalkHost) {
        switch action {
        case .pushToTalkDown:
            guard host.activeInputMode == .pushToTalk, let threadId = host.liveThreadId, !turnOpen
            else { return }
            openTurnThreadId = threadId
            host.stopPlayback()
            host.setForwarding(true)
            host.sendVoiceTurn(.begin, threadId: threadId)
            host.updateDucking(.talkPressed)
            host.observe(.talkPressed)
        case .pushToTalkUp:
            guard turnOpen else { return }
            openTurnThreadId = nil
            host.setForwarding(false)
            if let threadId = host.liveThreadId { host.sendVoiceTurn(.end, threadId: threadId) }
            host.updateDucking(.talkReleased)
            host.observe(.talkReleased)
            applyPendingInputMode()
        case .pushToTalkAbort:
            guard turnOpen else { return }
            openTurnThreadId = nil
            host.setForwarding(false)
            host.stopPlayback()
            if let threadId = host.liveThreadId { host.sendVoiceTurn(.discard, threadId: threadId) }
            host.updateDucking(.talkDiscarded)
            host.observe(.talkDiscarded)
            applyPendingInputMode()
        case .interrupt:
            host.stopPlayback()
            guard let threadId = host.liveThreadId else {
                // While reconnecting, the stop drops what JT would answer once back.
                if let threadId = host.voiceThreadId { host.sendVoiceTurn(.stop, threadId: threadId) }
                return
            }
            host.sendVoiceTurn(.stop, threadId: threadId)
            host.updateDucking(.stopPressed)
            host.observe(.replyEndedSilently)
        }
    }

    /// The user clicked an answer or a control: JT stops talking, and nothing answers the click.
    /// Unlike the stop keys it sends no stop, which would drop the news still to come; the backend
    /// cancels the reply with the click. A turn the user holds open goes on.
    func clicked() {
        guard let host else { return }
        host.stopPlayback()
        guard !turnOpen else { return }
        host.updateDucking(.stopPressed)
        host.observe(.replyEndedSilently)
    }

    /// The user chose a mode.
    func setInputMode(_ mode: VoiceInputMode) {
        guard let host else { return }
        if turnOpen {
            pendingInputMode = mode == host.activeInputMode ? nil : mode
            return
        }
        apply(mode)
    }

    /// The voice session ended or restarted: an open turn is taken back in its own conversation,
    /// so JT never answers it once back, and other audio comes back.
    func reset() {
        if let threadId = openTurnThreadId {
            host?.sendVoiceTurn(.discard, threadId: threadId)
        }
        openTurnThreadId = nil
        host?.setForwarding(false)
        host?.updateDucking(.sessionEnded)
        applyPendingInputMode()
    }

    /// The backend resolved a push-to-talk turn.
    func turnEnded(replyRequested: Bool) {
        host?.updateDucking(.turnEnded(replyRequested: replyRequested))
        if !replyRequested { host?.observe(.turnEndedWithoutReply) }
    }

    /// A reply finished; `toolCall`: a tool call whose result gets a reply.
    func responseDone(toolCall: Bool) {
        guard let host else { return }
        host.updateDucking(.responseDone(toolCall: toolCall))
        // Always listening keeps its bars as they were.
        if host.activeInputMode == .pushToTalk, !toolCall { host.observe(.replyEndedSilently) }
    }

    func responseCancelled() {
        host?.updateDucking(.responseCancelled)
    }

    private func applyPendingInputMode() {
        guard let mode = pendingInputMode else { return }
        pendingInputMode = nil
        apply(mode)
    }

    private func apply(_ mode: VoiceInputMode) {
        guard let host, mode != host.activeInputMode else { return }
        host.updateDucking(.sessionEnded)
        host.switchInputMode(to: mode)
    }
}

/// The `thread/voice/start` params with the chosen mode: the shell owns the mode, so every
/// start and reconnect uses it.
func realtimeStartParams(threadId: String, sessionId: String, inputMode: VoiceInputMode) -> [String: Any] {
    ["threadId": threadId, "outputModality": "audio", "voiceSessionId": sessionId, "inputMode": inputMode.rawValue]
}

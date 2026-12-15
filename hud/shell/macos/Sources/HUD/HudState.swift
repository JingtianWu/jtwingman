/// JT's general state, shown by the edge bars (`EdgeBarLook`) and by the page's Daily Context card,
/// which knows each state by its name here (`web/src/state/jt-state.ts`).
enum HudState: String, CaseIterable {
    case connecting
    case idle
    case listening
    case thinking
    case speaking
    case failed

    /// Tells the page the state.
    var pageScript: String { "window.hudState?.receive(\"\(rawValue)\")" }

    var pulses: Bool { self == .connecting || self == .thinking }

    /// Failed is drawn as an outline so it cannot be mistaken for a live state.
    var outlined: Bool { self == .failed }
}

/// What the shell observes; the most recent event wins, except a failure, which holds.
/// While the microphone cannot hear, the bars show failed over every other state.
enum HudEvent: Equatable {
    case connecting
    case sessionStarted
    case speechStarted
    case speechStopped
    case textSent
    case replyStarted
    case playback(active: Bool)
    case sessionFailed
    /// The provider ended the session for idleness: voice rests, which looks idle.
    case sessionRested
    case microphone(hears: Bool)
    /// Push to talk: the talk keys went down or up.
    case talkPressed
    case talkReleased
    /// Push to talk: the turn ended with nothing to answer.
    case turnEndedWithoutReply
    /// Push to talk: the turn was taken back.
    case talkDiscarded
    /// Push to talk: a reply finished without speaking and no tool result will be answered.
    case replyEndedSilently
}

struct HudStateTracker {
    private(set) var state: HudState = .connecting
    private var voiceState: HudState = .connecting
    private var playing = false
    private var microphoneHears = true

    /// The user is speaking, or JT is thinking or answering, whatever the microphone hears.
    var isBusy: Bool { playing || voiceState != .idle }

    /// Returns the new state when it changed.
    mutating func apply(_ event: HudEvent) -> HudState? {
        let previous = state
        switch event {
        case .connecting:
            playing = false
            voiceState = .connecting
        case .sessionStarted:
            voiceState = .idle
        case .sessionFailed:
            playing = false
            voiceState = .failed
        case .sessionRested:
            playing = false
            voiceState = .idle
        case .playback(let active):
            playing = active
            if voiceState != .failed {
                voiceState = active ? .speaking : (voiceState == .speaking ? .idle : voiceState)
            }
        case .speechStarted:
            if voiceState != .failed { voiceState = .listening }
        case .speechStopped, .textSent:
            if voiceState != .failed { voiceState = playing ? .speaking : .thinking }
        case .replyStarted:
            if voiceState == .thinking { voiceState = playing ? .speaking : .idle }
        case .microphone(let hears):
            microphoneHears = hears
        case .talkPressed:
            if voiceState != .failed { voiceState = .listening }
        case .talkReleased:
            if voiceState == .listening { voiceState = playing ? .speaking : .thinking }
        case .turnEndedWithoutReply, .replyEndedSilently:
            // A newer press may already be listening; only the wait for this reply ends.
            if voiceState == .thinking { voiceState = playing ? .speaking : .idle }
        case .talkDiscarded:
            if voiceState == .listening || voiceState == .thinking {
                voiceState = playing ? .speaking : .idle
            }
        }
        state = microphoneHears ? voiceState : .failed
        return state == previous ? nil : state
    }
}

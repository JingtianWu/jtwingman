import AppKit

/// What JT says, as text while it is said, on a panel of its own above every app. Clicks pass
/// through it and it never takes the keyboard. It reads the voice events the shell relays, so it
/// works whether or not the HUD's panels are open. Nothing is stored.
@MainActor
final class CaptionOverlay {
    /// How long the last words stay once JT has finished.
    static let lingering: TimeInterval = 2.5
    private static let fade: TimeInterval = 0.35

    private let panel: NSPanel
    private let view = CaptionView()
    private let reducesMotion: () -> Bool
    private let area: () -> (NSScreen, NSRect)?
    private var timeline = CaptionTimeline()
    private var phrase = CaptionPhrase()
    private var position: RealtimeAudioPosition?
    private var shown: CaptionTimeline.Speech?
    /// What JT shows on the display, where a caption may not go; nil until it is known.
    private var taken: [NSRect]?
    private var lingerTimer: Timer?
    private var watchTimer: Timer?
    private var looking = false
    private var hiding = 0

    /// What JT shows on a display besides captions: the HUD's panels and dialogs, and a drawing.
    var occupied: (NSScreen, @escaping @MainActor ([NSRect]) -> Void) -> Void = { $1([]) }

    /// The words on the display, nil when there is no caption.
    private(set) var text: String?
    /// Where they are, without the glow.
    var frame: NSRect? {
        text == nil ? nil : panel.frame.insetBy(dx: CaptionStyle.outset, dy: CaptionStyle.outset)
    }

    var isOn: Bool {
        didSet { if !isOn { hide(fading: false) } }
    }

    /// Tests pass a panel type that never reaches the display, and a display of their own.
    init(
        isOn: Bool,
        panelType: NSPanel.Type = NSPanel.self,
        reducesMotion: @escaping () -> Bool = { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion },
        area: @escaping () -> (NSScreen, NSRect)? = { NSScreen.withPointer.map { ($0, $0.visibleFrame) } })
    {
        self.isOn = isOn
        self.reducesMotion = reducesMotion
        self.area = area
        panel = OverlayPanelFactory.makePanel(
            contentRect: .zero, level: .statusBar, hasShadow: false, panelType: panelType)
        panel.ignoresMouseEvents = true
        panel.animationBehavior = .none
        panel.contentView = view
    }

    /// A voice event of the session that is on, as the backend sends it. JT's words and the ends
    /// of its replies count here; the player reports what is heard.
    func receive(_ event: String, _ params: [String: Any]?) {
        switch event {
        case "transcript":
            guard params?["role"] as? String == "assistant", let text = params?["text"] as? String else { return }
            timeline.transcript(text, final: params?["final"] as? Bool == true)
            update()
        case "replyDone", "replyCancelled":
            timeline.replyEnded(params?["replyId"] as? String, cancelled: event == "replyCancelled")
            update()
        default:
            break
        }
    }

    func audioStarted(_ position: RealtimeAudioPosition) {
        timeline.audioStarted(position)
    }

    /// Audio on its way to the player.
    func audio(_ samples: Data, at position: RealtimeAudioPosition) {
        timeline.audio(samples, at: position)
    }

    func played(_ progress: RealtimePlaybackProgress) {
        timeline.played(progress)
        update()
    }

    /// JT was interrupted, or its session ended: the caption goes at once.
    func stop() {
        timeline.stop()
        hide(fading: false)
    }

    /// A voice session starts: nothing of the last one is heard any more.
    func reset() {
        timeline.reset()
        hide(fading: false)
    }

    private func update() {
        guard let speech = timeline.speech else { return }
        let isNew = speech.position != position
        if isNew {
            position = speech.position
            phrase = CaptionPhrase()
        }
        // What has been said and is gone does not come back with the rest of its text.
        guard isOn, isNew || watchTimer != nil || timeline.isSpeaking else { return }
        if watchTimer == nil { watch() }
        if speech != shown { show(speech) }
        if timeline.isSpeaking {
            lingerTimer?.invalidate()
            lingerTimer = nil
        } else if lingerTimer == nil {
            lingerTimer = timer(after: Self.lingering, repeats: false) { $0.hide(fading: true) }
        }
    }

    private func show(_ speech: CaptionTimeline.Speech) {
        guard let taken, let (_, area) = area() else { return }
        shown = speech
        guard let place = CaptionPlace.find(in: area, avoiding: taken) else {
            // JT's own panels leave no room on this display.
            panel.orderOut(nil)
            text = nil
            return
        }
        let caption = phrase.caption(speech.text, known: speech.known, heard: speech.heard) {
            CaptionStyle.size($0, in: place) != nil
        }
        guard let caption else { return }
        // A single word wider than the room is cut off rather than left out.
        let size = CaptionStyle.size(caption, in: place) ?? place.frame.size
        let frame = NSRect(
            x: (place.frame.midX - size.width / 2).rounded(), y: place.frame.minY, width: size.width, height: size.height
        ).insetBy(dx: -CaptionStyle.outset, dy: -CaptionStyle.outset)
        if panel.frame != frame { panel.setFrame(frame, display: false) }
        if view.text != caption { view.text = caption }
        if text == nil { present() }
        text = caption
    }

    private func present() {
        hiding += 1
        let fades = !reducesMotion()
        animate(0) { $0.alphaValue = fades ? 0 : 1 }
        panel.orderFrontRegardless()
        if fades { animate(0.15) { $0.alphaValue = 1 } }
    }

    private func hide(fading: Bool) {
        lingerTimer?.invalidate()
        lingerTimer = nil
        watchTimer?.invalidate()
        watchTimer = nil
        taken = nil
        shown = nil
        guard text != nil || panel.isVisible else { return }
        text = nil
        hiding += 1
        let hide = hiding
        guard fading, !reducesMotion() else {
            panel.orderOut(nil)
            return
        }
        animate(Self.fade) { $0.alphaValue = 0 } then: { [weak self] in
            guard let self, self.hiding == hide else { return }
            self.panel.orderOut(nil)
        }
    }

    private func animate(
        _ seconds: TimeInterval, _ change: (NSPanel) -> Void, then: (@MainActor @Sendable () -> Void)? = nil)
    {
        NSAnimationContext.runAnimationGroup { context in
            context.duration = seconds
            change(panel.animator())
        } completionHandler: {
            Task { @MainActor in then?() }
        }
    }

    /// While a caption shows, follows what opens, closes or moves around it, and the pointer to
    /// another display.
    private func watch() {
        watchTimer = timer(after: 0.25, repeats: true) { $0.look() }
        look()
    }

    private func look() {
        guard !looking, let (screen, _) = area() else { return }
        looking = true
        occupied(screen) { [weak self] taken in
            self?.looking = false
            guard let self, self.watchTimer != nil else { return }
            self.taken = taken
            if let speech = self.timeline.speech, speech.position == self.position { self.show(speech) }
        }
    }

    private func timer(
        after seconds: TimeInterval, repeats: Bool, _ action: @escaping @MainActor (CaptionOverlay) -> Void) -> Timer
    {
        let timer = Timer(timeInterval: seconds, repeats: repeats) { [weak self] _ in
            MainActor.assumeIsolated { if let self { action(self) } }
        }
        RunLoop.main.add(timer, forMode: .common)
        return timer
    }
}

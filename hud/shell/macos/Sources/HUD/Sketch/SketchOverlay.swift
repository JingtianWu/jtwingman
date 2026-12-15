import AppKit

/// The sketch JT draws while it speaks, on a panel of its own over the other apps. Clicks pass
/// through it, except on its close control and on a named part the pointer is on, and it never takes
/// the keyboard. It works whether or
/// not the HUD's panels are open.
@MainActor
final class SketchOverlay {
    private let panel: NSPanel
    private let close: NSPanel
    private let view: SketchView
    private var timeline = SketchTimeline()
    private let now: () -> TimeInterval
    private var link: CADisplayLink?
    private var hiding = 0

    private let pointer: () -> NSPoint
    private var pointerMonitors: [Any] = []

    /// Whether a click may ask about the drawing now.
    var canAsk: () -> Bool = { false }
    /// The user clicked a named part: its name and the drawing's title, as the model wrote them.
    var onAsk: ((_ name: String, _ title: String) -> Void)?
    /// The sketch on the display is still being told, between two of its sentences too.
    var isTelling: Bool { timeline.isTelling }

    /// The sounds of drawing, on the player that speaks.
    var sounds: DrawingSounds?

    /// Where the middle of a display is free, when the HUD's panels are open on it.
    var freeArea: (NSScreen) -> NSRect = { $0.visibleFrame }

    var isShown: Bool { timeline.isShown }
    var isDrawing: Bool { timeline.isDrawing }
    /// The board on the display, its close control included but not its glow; nil when there is none.
    var boardFrame: NSRect? {
        timeline.isShown ? panel.frame.insetBy(dx: SketchBoard.outset, dy: SketchBoard.outset) : nil
    }

    /// Tests pass a panel type that never reaches the display.
    init(
        panelType: NSPanel.Type = NSPanel.self,
        now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
        pointer: @escaping () -> NSPoint = { NSEvent.mouseLocation })
    {
        self.now = now
        self.pointer = pointer
        view = SketchView()
        panel = OverlayPanelFactory.makePanel(
            contentRect: .zero, level: .floating, hasShadow: false, panelType: panelType)
        panel.ignoresMouseEvents = true
        panel.animationBehavior = .none
        panel.contentView = view
        close = OverlayPanelFactory.makePanel(
            contentRect: .zero, level: .floating, hasShadow: false, panelType: panelType)
        close.animationBehavior = .none
        close.contentView = SketchCloseView { [weak self] in self?.dismiss() }
        view.onClick = { [weak self] in self?.click() }
    }

    /// A sentence is about to be spoken: it is drawn once it sounds.
    func add(_ beat: SketchBeat) {
        timeline.add(beat)
        view.board.solids.follow(timeline)
    }

    func played(_ report: RealtimePlaybackProgress) {
        let wasShown = timeline.isShown
        guard timeline.played(report, at: now()) else { return }
        if !wasShown { show() }
        // While the display link runs, it draws this report with the next frame.
        if link == nil { redraw() }
        if timeline.isDrawing || view.board.isMoving { startLink() }
    }

    /// JT's speech stopped: the pen stops where it is. What is drawn stays until it is dismissed.
    func stop() {
        timeline.stop(at: now())
        view.board.solids.follow(timeline)
        redraw()
    }

    func dismiss() {
        guard timeline.isShown else { return }
        stopLink()
        hiding += 1
        let hide = hiding
        close.orderOut(nil)
        stopFollowingPointer()
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.18
            panel.animator().alphaValue = 0
        } completionHandler: {
            Task { @MainActor [weak self] in
                guard let self, self.hiding == hide else { return }
                self.panel.orderOut(nil)
                self.view.board.solids.follow(self.timeline)
                self.redraw()
            }
        }
        timeline.dismiss()
    }

    private func show() {
        hiding += 1
        guard let screen = NSScreen.withPointer else { return }
        let frame = Self.frame(in: freeArea(screen))
        panel.setFrame(frame, display: false)
        let button = SketchBoard.closeFrame(in: CGRect(origin: .zero, size: frame.size))
        close.setFrame(
            NSRect(
                x: frame.minX + button.minX, y: frame.maxY - button.maxY,
                width: button.width, height: button.height),
            display: false)
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0
            panel.animator().alphaValue = 0
        }
        panel.orderFrontRegardless()
        close.orderFrontRegardless()
        followPointer()
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.18
            panel.animator().alphaValue = 1
        }
    }

    /// As large as reads well in the area, centred.
    static func frame(in area: NSRect) -> NSRect {
        var width = min(1180, area.width * 0.66, max(0, area.width - 24))
        // A narrow area, such as between the HUD's panels, is used whole.
        if area.width < 1100 { width = min(1180, area.width - 24) }
        let tallest = area.height * 0.8
        while width > 320, SketchBoard.height(forWidth: width) > tallest { width -= 8 }
        let height = SketchBoard.height(forWidth: width)
        return NSRect(x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height).integral
    }

    // MARK: Asking about a part

    private func followPointer() {
        guard pointerMonitors.isEmpty else { return }
        pointerMonitors = [
            NSEvent.addGlobalMonitorForEvents(matching: .mouseMoved) { [weak self] _ in
                MainActor.assumeIsolated { self?.pointerMoved() }
            },
            NSEvent.addLocalMonitorForEvents(matching: .mouseMoved) { [weak self] event in
                MainActor.assumeIsolated { self?.pointerMoved() }
                return event
            },
        ].compactMap { $0 }
    }

    private func stopFollowingPointer() {
        pointerMonitors.forEach(NSEvent.removeMonitor)
        pointerMonitors = []
        hover(nil)
    }

    /// The panel takes the mouse only while the pointer is on something that can be asked about.
    func pointerMoved() {
        if hover(targetUnderPointer()), link == nil { redraw() }
    }

    private func targetUnderPointer() -> SketchTarget? {
        let point = pointer()
        guard timeline.isShown, panel.frame.contains(point), canAsk() else { return nil }
        let (area, unit) = drawingArea
        return view.board.target(
            at: CGPoint(x: (point.x - panel.frame.minX - area.minX) / unit, y: (panel.frame.maxY - point.y - area.minY) / unit),
            timeline, at: now())
    }

    private var drawingArea: (area: CGRect, unit: CGFloat) {
        let area = SketchBoard.area(in: CGRect(origin: .zero, size: panel.frame.size))
        return (area, area.width / SketchBoard.size.width)
    }

    /// Where a place on the board is on the display.
    func screenPoint(_ place: CGPoint) -> NSPoint {
        let (area, unit) = drawingArea
        return NSPoint(x: panel.frame.minX + area.minX + place.x * unit, y: panel.frame.maxY - area.minY - place.y * unit)
    }

    var takesMouse: Bool { !panel.ignoresMouseEvents }

    @discardableResult
    private func hover(_ target: SketchTarget?) -> Bool {
        guard target != view.board.hovered else { return false }
        view.board.hovered = target
        panel.ignoresMouseEvents = target == nil
        (target == nil ? NSCursor.arrow : .pointingHand).set()
        return true
    }

    /// The click asks about what is under the pointer now, if that may still be asked.
    func click() {
        guard let target = targetUnderPointer() else { return }
        hover(nil)
        redraw()
        onAsk?(target.name, timeline.title)
    }

    private func redraw() {
        view.timeline = timeline
        view.now = now()
        view.redraw()
        if timeline.isDrawing { sounds?.play(view.board.cue, at: view.now) } else { sounds?.quiet() }
    }

    private func startLink() {
        guard link == nil else { return }
        let link = view.displayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 60, preferred: 60)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    private func stopLink() {
        link?.invalidate()
        link = nil
    }

    @objc private func tick() {
        // What moves may have left the pointer, or come to it.
        if panel.frame.contains(pointer()) || view.board.hovered != nil { hover(targetUnderPointer()) }
        redraw()
        if !timeline.isDrawing, !view.board.isMoving { stopLink() }
    }
}

private final class SketchView: NSView {
    var timeline = SketchTimeline()
    var now: TimeInterval = 0
    let board = SketchBoard()
    /// While 3D models show, the panel lies under them and the marks over.
    private lazy var ground = SketchLayerView { [unowned self] in self.draw(.ground, in: $0) }
    private lazy var marks = SketchLayerView { [unowned self] in self.draw(.marks, in: $0) }
    private var solids: SolidDisplay?
    private var groundTitle: String?

    var onClick: () -> Void = {}

    override var isFlipped: Bool { true }
    // The layers on top only show.
    override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) { onClick() }

    func redraw() {
        board.reducesMotion = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        board.update(timeline, at: now)
        if board.solids.isShown {
            let solids = self.solids ?? stack()
            for layer in [ground, solids, marks] where layer.frame != bounds { layer.frame = bounds }
            let area = SketchBoard.area(in: bounds)
            solids.show(board.solids, in: area, unit: area.width / SketchBoard.size.width, scale: window?.backingScaleFactor ?? 2)
            if groundTitle != timeline.title {
                groundTitle = timeline.title
                ground.needsDisplay = true
                needsDisplay = true
            }
            marks.needsDisplay = true
        } else {
            if let solids {
                [ground, solids, marks].forEach { $0.removeFromSuperview() }
                self.solids = nil
                groundTitle = nil
            }
            needsDisplay = true
        }
    }

    private func stack() -> SolidDisplay {
        let solids = SolidDisplay()
        [ground, solids, marks].forEach(addSubview)
        self.solids = solids
        return solids
    }

    override func draw(_ dirtyRect: NSRect) {
        guard solids == nil, let context = NSGraphicsContext.current?.cgContext else { return }
        draw(.all, in: context)
    }

    private func draw(_ part: SketchBoard.Part, in context: CGContext) {
        guard timeline.isShown || !timeline.beats.isEmpty else { return }
        board.draw(timeline, at: now, in: context, bounds: bounds, scale: window?.backingScaleFactor ?? 2, part)
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .image }
    override func accessibilityLabel() -> String? {
        ([timeline.title] + timeline.beats.map(\.content.text)).joined(separator: ". ")
    }
}

/// One of the layers a sketch with 3D models is made of.
private final class SketchLayerView: NSView {
    private let paint: (CGContext) -> Void

    init(_ paint: @escaping (CGContext) -> Void) {
        self.paint = paint
        super.init(frame: .zero)
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        if let context = NSGraphicsContext.current?.cgContext { paint(context) }
    }
}

/// The one part of the sketch that takes clicks.
private final class SketchCloseView: NSView {
    private let action: () -> Void
    private var hovered = false {
        didSet { needsDisplay = true }
    }

    init(action: @escaping () -> Void) {
        self.action = action
        super.init(frame: .zero)
        addTrackingArea(NSTrackingArea(
            rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {
        if bounds.contains(convert(event.locationInWindow, from: nil)) { action() }
    }
    override func mouseEntered(with event: NSEvent) { hovered = true }
    override func mouseExited(with event: NSEvent) { hovered = false }

    override func draw(_ dirtyRect: NSRect) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        Self.draw(in: bounds, hovered: hovered, context)
    }

    static func draw(in bounds: CGRect, hovered: Bool, _ context: CGContext) {
        let shape = CGPath.through(SketchPen.chamfered(bounds.insetBy(dx: 1, dy: 1), cut: 6), closed: true)
        context.addPath(shape)
        context.setFillColor((hovered ? SketchStyle.gold.withAlphaComponent(0.28) : SketchStyle.surface).cgColor)
        context.fillPath()
        context.addPath(shape)
        let cross = bounds.insetBy(dx: 9, dy: 9)
        context.move(to: CGPoint(x: cross.minX, y: cross.minY))
        context.addLine(to: CGPoint(x: cross.maxX, y: cross.maxY))
        context.move(to: CGPoint(x: cross.minX, y: cross.maxY))
        context.addLine(to: CGPoint(x: cross.maxX, y: cross.minY))
        context.setLineWidth(1.2)
        context.setStrokeColor((hovered ? SketchStyle.goldHot : SketchStyle.gold).cgColor)
        context.strokePath()
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .button }
    override func accessibilityLabel() -> String? { "Close drawing" }
    override func accessibilityPerformPress() -> Bool {
        action()
        return true
    }
}

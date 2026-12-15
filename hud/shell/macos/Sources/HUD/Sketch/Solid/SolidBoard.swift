import AppKit
import Metal
import QuartzCore

/// The 3D models of the sketches a timeline holds: built before their sentences sound, and moved
/// by the same progress that draws the flat marks.
@MainActor
final class SolidBoard {
    /// A mark's place among a timeline's sentences.
    struct Source: Equatable {
        let reply: String
        let mark: Int
    }

    struct Placed {
        let model: SolidModel
        let sources: [Source]
        fileprivate(set) var scene: SolidScene?
        fileprivate(set) var shares: [Double]
        var isShown: Bool { (shares.first ?? 0) > 0 }
    }

    private struct Told {
        var frame: CGRect
        var marks: [SolidMark]
        var sources: [Source]
    }

    /// How long models keep moving after the last sentence, before they rest.
    static let restAfter: TimeInterval = 45
    static let queue = MTLCreateSystemDefaultDevice()?.makeCommandQueue()

    private(set) var placed: [String: Placed] = [:]
    /// The models' own time, which stops when JT is stopped and slows to rest at the end.
    private(set) var clock = 0.0
    private var pace = 0.0
    private(set) var still = false
    private var last: TimeInterval?
    private var lastDrawing: TimeInterval?
    /// The part the pointer is on.
    var hovered: SketchTarget.Part? {
        didSet { for (key, one) in placed { one.model.hovered = hovered?.model == key ? hovered?.entry : nil } }
    }

    /// The labelled part at a point of the board.
    func target(at point: CGPoint) -> SketchTarget? {
        for (key, one) in placed where one.isShown && one.model.frame.contains(point) {
            let place = CGPoint(x: point.x - one.model.frame.minX, y: point.y - one.model.frame.minY)
            if let (entry, name) = one.model.labelled(at: place, one.shares) {
                return SketchTarget(name: name, part: SketchTarget.Part(model: key, entry: entry))
            }
        }
        return nil
    }

    /// The parts that came into place in the last update, by their size beside their model.
    private(set) var landed: [Float] = []
    private var canvases: [String: SolidCanvas] = [:]

    var isEmpty: Bool { placed.isEmpty }
    var isShown: Bool { placed.values.contains(where: \.isShown) }
    /// What the drawing sets moving still goes on, or is coming to rest.
    var isGoing: Bool { pace > 0 }
    /// Something still moves, so the display has to follow it.
    var isMoving: Bool { pace > 0 && isShown }

    /// Takes over the models of what shows and of what is about to; keeps the ones told before.
    func follow(_ timeline: SketchTimeline) {
        var told: [String: Told] = [:]
        Self.read(timeline.beats.map(\.content) + (timeline.upcomingContinues ? timeline.upcoming : []), into: &told)
        if !timeline.upcomingContinues { Self.read(timeline.upcoming, into: &told) }
        for key in placed.keys where told[key] == nil {
            placed[key] = nil
            canvases[key] = nil
        }
        for (key, next) in told where placed[key]?.sources != next.sources {
            let before = placed[key]
            let model = SolidModel(next.marks, frame: next.frame, after: before?.model)
            var scene = before?.scene
            if scene == nil, let queue = Self.queue {
                scene = SolidScene(model, device: queue.device)
                scene?.warm(queue)
            }
            placed[key] = Placed(model: model, sources: next.sources, scene: scene, shares: next.marks.map { _ in 0 })
        }
    }

    private static func read(_ beats: [SketchBeat], into told: inout [String: Told]) {
        // The same name in a later sketch is another model, unless that sketch goes on with it.
        var keys: [String: String] = [:]
        for beat in beats {
            for (index, mark) in beat.marks.enumerated() {
                guard case let .solid(solid) = mark.shape else { continue }
                let source = Source(reply: beat.replyId, mark: index)
                if case let .place(id, frame, _, _, _) = solid, keys[id] == nil {
                    let key = "\(beat.sketchId) \(id)"
                    keys[id] = key
                    told[key] = Told(frame: frame, marks: [solid], sources: [source])
                } else if case .change = solid, let key = keys[solid.model] {
                    told[key]?.marks.append(solid)
                    told[key]?.sources.append(source)
                }
            }
        }
    }

    /// Moves every model to `now`; `share` says how far a mark of a sentence is drawn.
    func update(_ timeline: SketchTimeline, at now: TimeInterval, still: Bool, share: (Source) -> Double, told: (Source) -> Double) {
        let passed = min(0.1, max(0, now - (last ?? now)))
        last = now
        if timeline.isDrawing { lastDrawing = now }
        let goes = timeline.isShown && !timeline.isStopped && now - (lastDrawing ?? now) < Self.restAfter
        let easing = passed / (timeline.isStopped ? 0.25 : 1.2)
        pace = still ? 0 : min(1, max(0, pace + (goes ? easing : -easing)))
        if goes, !still, pace == 0 { pace = 0.01 }
        clock += passed * pace
        landed = []
        for key in placed.keys {
            guard var one = placed[key] else { continue }
            let shares = one.sources.map(share)
            if timeline.isDrawing { landed += one.model.landed(from: one.shares, to: shares) }
            one.shares = shares
            placed[key] = one
            guard one.isShown else { continue }
            one.model.update(
                shares: one.shares, told: one.sources.map(told), passed: passed * pace, clock: clock, still: still,
                ended: !timeline.isTelling)
            self.still = still
        }
    }

    /// Draws the models into a board drawn off screen, in board units.
    func draw(in context: CGContext, scale: CGFloat) {
        guard let queue = Self.queue else { return }
        for (key, one) in placed where one.isShown {
            let frame = one.model.frame
            let (width, height) = (Int(frame.width * scale), Int(frame.height * scale))
            if canvases[key]?.size.width != width || canvases[key]?.size.height != height {
                canvases[key] = SolidCanvas(queue, width: width, height: height)
            }
            guard let scene = one.scene else { continue }
            scene.waitUntilReady()
            scene.update(one.model, shares: one.shares, still: still)
            guard let picture = canvases[key]?.picture(of: scene) else { continue }
            context.saveGState()
            context.translateBy(x: frame.minX, y: frame.maxY)
            context.scaleBy(x: 1, y: -1)
            let area = CGRect(origin: .zero, size: frame.size)
            context.clip(to: area, mask: SolidCanvas.feather)
            context.interpolationQuality = .high
            context.draw(picture, in: area)
            context.restoreGState()
        }
    }

    func drawLabels(in context: CGContext) {
        for one in placed.values where one.isShown { one.model.drawLabels(in: context) }
    }
}

/// Shows the models on the display, straight from the graphics card.
@MainActor
final class SolidDisplay: NSView {
    private struct Surface {
        let layer: CAMetalLayer
        var canvas: SolidCanvas?
    }

    private var surfaces: [String: Surface] = [:]

    override var isFlipped: Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    init() {
        super.init(frame: .zero)
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// `area` is the board's drawing area in this view, from its top left.
    func show(_ board: SolidBoard, in area: CGRect, unit: CGFloat, scale: CGFloat) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        for (key, surface) in surfaces where board.placed[key]?.isShown != true {
            surface.layer.removeFromSuperlayer()
            surfaces[key] = nil
        }
        guard let queue = SolidBoard.queue else { return }
        for (key, one) in board.placed where one.isShown {
            // Still being made ready: it comes in as far as the sentence has got by then.
            guard let scene = one.scene, scene.isReady else { continue }
            scene.update(one.model, shares: one.shares, still: board.still)
            var surface = surfaces[key] ?? Surface(layer: makeLayer(queue.device))
            let frame = one.model.frame
            surface.layer.frame = CGRect(
                x: area.minX + frame.minX * unit, y: area.minY + frame.minY * unit,
                width: frame.width * unit, height: frame.height * unit)
            surface.layer.mask?.frame = surface.layer.bounds
            let size = (width: Int(surface.layer.frame.width * scale), height: Int(surface.layer.frame.height * scale))
            if surface.canvas?.size.width != size.width || surface.canvas?.size.height != size.height {
                surface.canvas = SolidCanvas(queue, width: size.width, height: size.height, keepsPicture: false)
                surface.layer.contentsScale = scale
                surface.layer.drawableSize = CGSize(width: size.width, height: size.height)
            }
            surfaces[key] = surface
            // No free drawable: the display is behind, and the next frame will do.
            guard let canvas = surface.canvas, let drawable = surface.layer.nextDrawable(),
                  let buffer = queue.makeCommandBuffer()
            else { continue }
            scene.render(into: drawable.texture, through: canvas, with: buffer)
            buffer.present(drawable)
            buffer.commit()
        }
    }

    private func makeLayer(_ device: MTLDevice) -> CAMetalLayer {
        let layer = CAMetalLayer()
        layer.device = device
        layer.pixelFormat = SolidCanvas.format
        layer.isOpaque = false
        layer.allowsNextDrawableTimeout = true
        layer.maximumDrawableCount = 3
        let mask = CALayer()
        mask.contents = SolidCanvas.edges
        mask.contentsGravity = .resize
        layer.mask = mask
        self.layer?.addSublayer(layer)
        return layer
    }
}

import AppKit

/// The board a sketch is drawn on: where each mark falls in its sentence, and how it looks now.
@MainActor
final class SketchBoard {
    /// The drawing area in the units marks use, origin at its top left.
    nonisolated static let size = CGSize(width: 1600, height: 1000)

    private static let header: CGFloat = 52
    private static let footer: CGFloat = 26
    private static let side: CGFloat = 22
    private static let cut: CGFloat = 16
    /// Room around the panel for its glow and shadow.
    static let outset: CGFloat = 14
    /// How fast a ball goes along its line, in board units each second.
    private static let ballSpeed: CGFloat = 520

    private struct Laid {
        let content: SketchBeat
        let inks: [SketchInk]
        /// Each mark's own pace.
        let seconds: [Double]
    }

    /// What to draw: a display that shows 3D models needs the panel under them and the marks over.
    enum Part { case all, ground, marks }

    /// The user asked macOS for less motion: each mark appears whole when its turn comes.
    var reducesMotion = false
    private var laid: [Laid] = []
    /// The panel and the finished beats as one picture, redrawn only when another beat finishes.
    private struct Settled {
        let beats: Int
        let title: String
        /// The panel is part of the picture; 3D models go between the two.
        let onGround: Bool
        let size: CGSize
        let scale: CGFloat
        let image: CGImage
    }

    private var settled: Settled?
    private var ground: Settled?
    /// What the pointer is on, lit up.
    var hovered: SketchTarget? {
        didSet { solids.hovered = hovered?.part }
    }

    /// When each ball set off along its line, by the models' clock.
    private var departures: [String: Double] = [:]
    /// Something on the board moves by itself, so the display has to follow it.
    var isMoving: Bool { solids.isMoving || (solids.isGoing && !departures.isEmpty) }

    /// What the last update drew, for its sounds.
    private(set) var cue = DrawingCue()
    private var drawn: [String: Double] = [:]
    /// The 3D models among the marks.
    let solids = SolidBoard()

    /// The whole size, outset included, for a drawing area of this width.
    static func height(forWidth width: CGFloat) -> CGFloat {
        (width - 2 * (outset + side)) * size.height / size.width + header + footer + 2 * outset
    }

    /// The close control's place in a board of this size.
    static func closeFrame(in bounds: CGRect) -> CGRect {
        CGRect(x: bounds.maxX - outset - side - 24, y: bounds.minY + outset + 14, width: 26, height: 26)
    }

    /// Where marks go in a board of this size.
    static func area(in bounds: CGRect) -> CGRect {
        let panel = bounds.insetBy(dx: outset, dy: outset)
        return CGRect(
            x: panel.minX + side, y: panel.minY + header, width: panel.width - 2 * side, height: panel.height - header - footer)
    }

    /// Brings the 3D models to `now`; the marks need nothing before they are drawn.
    func update(_ timeline: SketchTimeline, at now: TimeInterval) {
        layOut(timeline.beats)
        solids.update(timeline, at: now, still: reducesMotion) { source in
            guard let beat = timeline.beats.firstIndex(where: { $0.content.replyId == source.reply }) else { return 0 }
            let progress = timeline.progress(of: beat, at: now)
            guard progress > 0 else { return 0 }
            return Self.shares(of: laid[beat].seconds, at: progress, sentence: timeline.beats[beat].seconds)[source.mark]
        } told: { source in
            timeline.beats.firstIndex { $0.content.replyId == source.reply }.map { timeline.progress(of: $0, at: now) } ?? 0
        }
        cue = listen(timeline, at: now)
        var under: [String: Double] = [:]
        for (index, beat) in laid.enumerated() {
            let shares = Self.shares(of: beat.seconds, at: timeline.progress(of: index, at: now), sentence: timeline.beats[index].seconds)
            for (mark, ink) in beat.inks.enumerated() where ink.way != nil && shares[mark] >= 1 {
                let key = "\(beat.content.replyId) \(mark)"
                under[key] = departures[key] ?? solids.clock
            }
        }
        departures = under
    }

    /// The balls on their way, each with a short fading trail.
    private func drawBalls(in context: CGContext) {
        for beat in laid {
            for (mark, ink) in beat.inks.enumerated() {
                guard let way = ink.way, let start = departures["\(beat.content.replyId) \(mark)"], way.length > 0 else { continue }
                let gone = CGFloat(solids.clock - start) * Self.ballSpeed / way.length
                for step in (0..<14).reversed() {
                    let share = gone - CGFloat(step) * 9 / way.length
                    guard share > 0, let (_, at) = way.drawn(share.truncatingRemainder(dividingBy: 1)) else { continue }
                    let fade = 1 - CGFloat(step) / 14
                    context.setFillColor(SketchStyle.goldHot.withAlphaComponent(0.3 * fade).cgColor)
                    let radius = 4 + 7 * fade
                    context.fillEllipse(in: CGRect(x: at.x - radius, y: at.y - radius, width: 2 * radius, height: 2 * radius))
                }
                guard let (_, at) = way.drawn(max(gone.truncatingRemainder(dividingBy: 1), 0.0001)) else { continue }
                for (radius, color) in [
                    (30.0, SketchStyle.goldHot.withAlphaComponent(0.12)), (19.0, SketchStyle.goldHot.withAlphaComponent(0.3)),
                    (11.0, SketchStyle.textPrimary),
                ] {
                    context.setFillColor(color.cgColor)
                    context.fillEllipse(in: CGRect(x: at.x - radius, y: at.y - radius, width: 2 * radius, height: 2 * radius))
                }
            }
        }
    }

    /// The pen sounds only while its line grows: not while the sentence's audio stalls, nor for what
    /// appears at once.
    private func listen(_ timeline: SketchTimeline, at now: TimeInterval) -> DrawingCue {
        guard timeline.isDrawing else {
            drawn = [:]
            return DrawingCue()
        }
        var cue = DrawingCue(landings: solids.landed)
        for (index, beat) in laid.enumerated() {
            let progress = timeline.progress(of: index, at: now)
            guard progress > 0, progress < 1 else { continue }
            let before = drawn.updateValue(progress, forKey: beat.content.replyId) ?? 0
            guard progress > before, !reducesMotion else { continue }
            let shares = Self.shares(of: beat.seconds, at: progress, sentence: timeline.beats[index].seconds)
            for (ink, share) in zip(beat.inks, shares) { cue.pen = max(cue.pen, ink.pressure(share)) }
        }
        return cue
    }

    func draw(
        _ timeline: SketchTimeline, at now: TimeInterval, in context: CGContext, bounds: CGRect, scale: CGFloat, _ part: Part = .all)
    {
        layOut(timeline.beats)
        let panel = bounds.insetBy(dx: Self.outset, dy: Self.outset)
        let area = Self.area(in: bounds)
        let unit = area.width / Self.size.width
        if solids.isShown || part != .all {
            if part != .marks {
                drawGround(panel, title: timeline.title, bounds: bounds, scale: scale, in: context)
                if part == .ground { return }
                context.saveGState()
                context.translateBy(x: area.minX, y: area.minY)
                context.scaleBy(x: unit, y: unit)
                solids.draw(in: context, scale: unit * scale)
                context.restoreGState()
            }
        }
        let finished = laid.indices.prefix { timeline.progress(of: $0, at: now) >= 1 }.count
        settle(finished, title: timeline.title, onGround: !solids.isShown && part == .all, bounds: bounds, panel: panel, area: area, unit: unit, scale: scale)
        if let settled { context.drawFlipped(settled.image, in: bounds) }
        drawSteps(timeline, at: now, under: panel, in: context)
        context.saveGState()
        Self.clip(to: area, in: context)
        context.translateBy(x: area.minX, y: area.minY)
        context.scaleBy(x: unit, y: unit)
        var tip: CGPoint?
        for index in laid.indices.dropFirst(finished) {
            let progress = timeline.progress(of: index, at: now)
            tip = draw(laid[index], progress, seconds: timeline.beats[index].seconds, in: context) ?? tip
        }
        drawBalls(in: context)
        solids.drawLabels(in: context)
        if let frame = hovered?.frame { Self.light(frame, in: context) }
        if let tip, timeline.isDrawing { Self.drawTip(tip, in: context) }
        context.restoreGState()
    }

    /// How far each of a beat's marks is drawn: they start one after another across the sentence,
    /// each at the pen's own pace unless the sentence leaves it less.
    static func shares(of seconds: [Double], at progress: Double, sentence: Double) -> [Double] {
        let reached = progress / SketchTimeline.drawingShare
        guard reached < 1 else { return seconds.map { _ in 1 } }
        let weights = seconds.map { $0 + 0.3 }
        let total = weights.reduce(0, +)
        var start = 0.0
        return zip(seconds, weights).map { own, weight in
            let slot = weight / total
            defer { start += slot }
            // A long sentence slows the pen a little rather than leaving it idle.
            let natural = max(own, 0.12) * 1.6 / max(sentence * SketchTimeline.drawingShare, 0.001)
            return min(1, max(0, (reached - start) / min(slot, natural)))
        }
    }

    private func draw(
        _ laid: Laid, _ progress: Double, seconds: Double, in context: CGContext) -> CGPoint?
    {
        guard progress > 0 else { return nil }
        var tip: CGPoint?
        for (ink, share) in zip(laid.inks, Self.shares(of: laid.seconds, at: progress, sentence: seconds)) where share > 0 {
            tip = ink.draw(reducesMotion ? 1 : share, in: context) ?? tip
        }
        return tip
    }

    /// The named thing at a point of the board, once it is drawn: a 3D part or its label first, then
    /// the smallest flat shape.
    func target(at point: CGPoint, _ timeline: SketchTimeline, at now: TimeInterval) -> SketchTarget? {
        if let found = solids.target(at: point) { return found }
        var found: SketchTarget?
        for (index, beat) in laid.enumerated() where index < timeline.beats.count {
            let progress = timeline.progress(of: index, at: now)
            let shares = Self.shares(of: beat.seconds, at: progress, sentence: timeline.beats[index].seconds)
            for (mark, share) in zip(beat.content.marks, shares) where share >= 1 && progress > 0 {
                for target in mark.targets {
                    guard let frame = target.frame, frame.insetBy(dx: -8, dy: -8).contains(point),
                          SketchTarget.question(about: target.name, in: "") != nil
                    else { continue }
                    if let best = found?.frame, best.width * best.height < frame.width * frame.height { continue }
                    found = target
                }
            }
        }
        return found
    }

    /// The light on a name the pointer is on.
    static func light(_ frame: CGRect, in context: CGContext) {
        let around = CGPath.through(SketchPen.chamfered(frame.insetBy(dx: -9, dy: -9), cut: 10), closed: true)
        context.addPath(around)
        context.setFillColor(SketchStyle.goldHot.withAlphaComponent(0.1).cgColor)
        context.fillPath()
        for (width, strength) in [(9.0, 0.08), (2.2, 0.95)] {
            context.addPath(around)
            context.setLineWidth(width)
            context.setStrokeColor(SketchStyle.goldHot.withAlphaComponent(strength).cgColor)
            context.strokePath()
        }
    }

    /// The pen: a small bright point where the line grows.
    private static func drawTip(_ tip: CGPoint, in context: CGContext) {
        for (radius, strength) in [(17.0, 0.12), (9.0, 0.3), (4.0, 1.0)] {
            context.setFillColor(SketchStyle.goldHot.withAlphaComponent(strength).cgColor)
            context.fillEllipse(in: CGRect(x: tip.x - radius, y: tip.y - radius, width: 2 * radius, height: 2 * radius))
        }
    }

    private func layOut(_ beats: [SketchTimeline.Beat]) {
        let kept = zip(laid, beats).prefix { $0.content == $1.content }.count
        if kept < laid.count {
            laid.removeSubrange(kept...)
            if let settled, settled.beats > kept { self.settled = nil }
        }
        for beat in beats.dropFirst(kept) {
            let inks = beat.content.marks.enumerated().map { index, mark in
                SketchInk(mark, seed: UInt64(beat.content.index) << 16 | UInt64(index))
            }
            laid.append(Laid(content: beat.content, inks: inks, seconds: zip(inks, beat.content.marks).map { ink, mark in
                if case let .solid(solid) = mark.shape { solid.seconds } else { ink.seconds }
            }))
        }
    }

    /// Marks stay inside the panel, whatever their glow.
    private static func clip(to area: CGRect, in context: CGContext) {
        context.clip(to: area.insetBy(dx: -side / 2, dy: -8))
    }

    /// The panel alone, kept as a picture.
    private func drawGround(_ panel: CGRect, title: String, bounds: CGRect, scale: CGFloat, in context: CGContext) {
        if ground?.title != title || ground?.size != bounds.size || ground?.scale != scale {
            guard let canvas = Self.canvas(bounds.size, scale: scale) else { return }
            canvas.translateBy(x: -bounds.minX, y: -bounds.minY)
            drawPanel(panel, title: title, in: canvas)
            ground = canvas.makeImage().map { Settled(beats: 0, title: title, onGround: true, size: bounds.size, scale: scale, image: $0) }
        }
        if let ground { context.drawFlipped(ground.image, in: bounds) }
    }

    private func settle(
        _ count: Int, title: String, onGround: Bool, bounds: CGRect, panel: CGRect, area: CGRect, unit: CGFloat, scale: CGFloat)
    {
        let previous = settled.flatMap {
            $0.beats <= count && $0.title == title && $0.onGround == onGround && $0.size == bounds.size && $0.scale == scale ? $0 : nil
        }
        guard previous?.beats != count, let canvas = Self.canvas(bounds.size, scale: scale) else { return }
        canvas.translateBy(x: -bounds.minX, y: -bounds.minY)
        if let previous {
            canvas.drawFlipped(previous.image, in: bounds)
        } else if onGround {
            drawPanel(panel, title: title, in: canvas)
        }
        Self.clip(to: area, in: canvas)
        canvas.translateBy(x: area.minX, y: area.minY)
        canvas.scaleBy(x: unit, y: unit)
        for beat in laid[(previous?.beats ?? 0)..<count] {
            for ink in beat.inks { ink.draw(1, in: canvas) }
        }
        settled = canvas.makeImage().map {
            Settled(beats: count, title: title, onGround: onGround, size: bounds.size, scale: scale, image: $0)
        }
    }

    /// A bitmap whose origin is at its top left, as the board's view is.
    static func canvas(_ size: CGSize, scale: CGFloat) -> CGContext? {
        guard let context = CGContext(
            data: nil, width: Int(size.width * scale), height: Int(size.height * scale), bitsPerComponent: 8,
            bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { return nil }
        context.translateBy(x: 0, y: CGFloat(Int(size.height * scale)))
        context.scaleBy(x: scale, y: -scale)
        return context
    }

    private func drawPanel(_ panel: CGRect, title: String, in context: CGContext) {
        let shape = CGPath.through(SketchPen.chamfered(panel, cut: Self.cut), closed: true)
        context.saveGState()
        context.setShadow(offset: .zero, blur: Self.outset * 0.9, color: NSColor.black.withAlphaComponent(0.6).cgColor)
        context.addPath(shape)
        // Nearly opaque, so gold reads the same over a white window as over a dark one.
        context.setFillColor(SketchStyle.surface.withAlphaComponent(0.9).cgColor)
        context.fillPath()
        context.restoreGState()

        context.saveGState()
        context.addPath(shape)
        context.clip()
        if let gradient = CGGradient(
            colorsSpace: nil,
            colors: [SketchStyle.gold.withAlphaComponent(0.11).cgColor, SketchStyle.gold.withAlphaComponent(0).cgColor] as CFArray,
            locations: [0, 1])
        {
            context.drawLinearGradient(
                gradient, start: panel.origin, end: CGPoint(x: panel.midX, y: panel.maxY * 0.8), options: [])
        }
        context.setStrokeColor(SketchStyle.gold.withAlphaComponent(0.045).cgColor)
        context.setLineWidth(1)
        for x in stride(from: panel.minX + Self.side, to: panel.maxX, by: 28) {
            context.move(to: CGPoint(x: x, y: panel.minY))
            context.addLine(to: CGPoint(x: x, y: panel.maxY))
        }
        for y in stride(from: panel.minY + Self.header, to: panel.maxY, by: 28) {
            context.move(to: CGPoint(x: panel.minX, y: y))
            context.addLine(to: CGPoint(x: panel.maxX, y: y))
        }
        context.strokePath()
        context.restoreGState()

        for (width, strength) in [(4.0, 0.1), (1.0, 0.72)] {
            context.addPath(shape)
            context.setLineWidth(width)
            context.setStrokeColor(SketchStyle.gold.withAlphaComponent(strength).cgColor)
            context.strokePath()
        }

        let heading = NSAttributedString(string: title.uppercased(), attributes: [
            .font: SketchStyle.font(15, bold: true), .kern: 2.4,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): SketchStyle.gold.cgColor,
        ])
        context.saveGState()
        context.clip(to: CGRect(x: panel.minX, y: panel.minY, width: panel.width - 70, height: Self.header))
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        context.textPosition = CGPoint(x: panel.minX + Self.side, y: panel.minY + 33)
        CTLineDraw(CTLineCreateWithAttributedString(heading), context)
        context.restoreGState()
    }

    /// A row of short bars, one for each sentence of the sketch being told.
    private func drawSteps(_ timeline: SketchTimeline, at now: TimeInterval, under panel: CGRect, in context: CGContext) {
        guard let last = timeline.beats.last?.content else { return }
        let own = timeline.beats.indices.filter { timeline.beats[$0].content.sketchId == last.sketchId }
        let width: CGFloat = 22, gap: CGFloat = 6
        var x = panel.maxX - Self.side - CGFloat(last.count) * (width + gap) + gap
        for step in 0..<last.count {
            let done = own.first { timeline.beats[$0].content.index == step }.map { timeline.progress(of: $0, at: now) } ?? 0
            let bar = CGRect(x: x, y: panel.maxY - 15, width: width, height: 2)
            context.setFillColor(SketchStyle.gold.withAlphaComponent(0.22).cgColor)
            context.fill(bar)
            context.setFillColor(SketchStyle.goldHot.cgColor)
            context.fill(CGRect(x: bar.minX, y: bar.minY, width: bar.width * done, height: bar.height))
            x += width + gap
        }
    }
}

extension CGContext {
    /// Draws an image upright where the origin is at the top left.
    func drawFlipped(_ image: CGImage, in rect: CGRect) {
        saveGState()
        translateBy(x: rect.minX, y: rect.maxY)
        scaleBy(x: 1, y: -1)
        // Drawn at its own size: no smoothing to pay for.
        interpolationQuality = .none
        draw(image, in: CGRect(origin: .zero, size: rect.size))
        restoreGState()
    }
}

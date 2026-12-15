import AppKit
import CoreGraphics
import Foundation

struct SoftwareCursorGlyphRenderState {
    let rotation: CGFloat
    let cursorBodyOffset: CGVector
    let pressProgress: CGFloat

    init(
        rotation: CGFloat,
        cursorBodyOffset: CGVector,
        pressProgress: CGFloat
    ) {
        self.rotation = rotation
        self.cursorBodyOffset = cursorBodyOffset
        self.pressProgress = pressProgress
    }

    var appKitDrawingState: SoftwareCursorGlyphRenderState {
        SoftwareCursorGlyphRenderState(
            rotation: -rotation,
            cursorBodyOffset: CGVector(dx: cursorBodyOffset.dx, dy: -cursorBodyOffset.dy),
            pressProgress: pressProgress
        )
    }
}

enum SoftwareCursorGlyphMetrics {
    static let windowSize = CGSize(width: 126, height: 126)
    static let tipAnchor = CGPoint(x: 58.0, y: 67.0)
    static let cursorResourceName = "cursor"
    /// Where the artwork's tip points: 22.5 degrees left of up, `LEAN` in `build_jt_cursor.py`.
    static let targetNeutralHeading = -(112.5 * CGFloat.pi / 180)
}

enum SoftwareCursorGlyphRenderer {
    private static let cursorImage = loadCursorImage()

    static func draw(
        in bounds: CGRect,
        context: CGContext,
        state: SoftwareCursorGlyphRenderState
    ) {
        drawCursorImage(
            cursorImage,
            in: bounds,
            context: context,
            state: state.appKitDrawingState
        )
    }

    private static func drawCursorImage(
        _ image: NSImage,
        in bounds: CGRect,
        context: CGContext,
        state: SoftwareCursorGlyphRenderState
    ) {
        let motionCompression = min(hypot(state.cursorBodyOffset.dx, state.cursorBodyOffset.dy) * 0.008, 0.018)
        let pulseCompression = state.pressProgress * 0.03

        context.saveGState()
        context.interpolationQuality = .high
        context.translateBy(
            x: bounds.midX + state.cursorBodyOffset.dx,
            y: bounds.midY + state.cursorBodyOffset.dy
        )
        context.rotate(by: state.rotation)
        context.scaleBy(
            x: 1 - motionCompression - pulseCompression,
            y: 1 + (pulseCompression * 0.4)
        )
        context.translateBy(x: -bounds.midX, y: -bounds.midY)
        image.draw(in: bounds, from: .zero, operation: .sourceOver, fraction: 1)
        context.restoreGState()
    }
}

func loadCursorImage(bundle: Bundle = .module) -> NSImage {
    if let url = bundle.url(
        forResource: SoftwareCursorGlyphMetrics.cursorResourceName,
        withExtension: "png"
    ), let image = NSImage(contentsOf: url) {
        return image
    }

    preconditionFailure("Missing bundled cursor.png resource.")
}

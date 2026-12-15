import AppKit
import CoreImage
import SceneKit

/// How each plain material name looks in JT's black and gold: dark bodies, gold edges, and muted
/// real colours where the model asked for one.
struct SolidFinish: Equatable {
    var body: SIMD3<Float>
    var metal: Float
    var rough: Float
    var alpha: Float = 1
    /// Light of its own.
    var light = SIMD3<Float>()
    /// The bright rim where the surface turns away.
    var rim: Float
    var rimColor = SolidFinish.gold
    var edge = SolidFinish.hot
    var edgeAlpha: Float

    static let gold = SIMD3<Float>(0.79, 0.60, 0.16)
    static let hot = SIMD3<Float>(0.95, 0.78, 0.33)

    init(_ material: SolidMaterial, _ tint: SolidTint?) {
        let color = tint?.color
        switch material {
        case .dark:
            body = color.map { $0 * 0.34 } ?? SIMD3(0.075, 0.066, 0.045)
            (metal, rough, rim, edgeAlpha) = (0.35, 0.36, 0.95, 0.95)
        case .metal:
            body = color.map { $0 * 0.85 + 0.06 } ?? SIMD3(0.56, 0.55, 0.53)
            (metal, rough, rim, edgeAlpha) = (1, 0.34, 0.22, 0.55)
        case .gold:
            body = SIMD3(0.93, 0.67, 0.22)
            (metal, rough, rim, edgeAlpha) = (1, 0.27, 0.2, 0.7)
        case .shiny:
            body = color ?? SIMD3(0.42, 0.38, 0.3)
            (metal, rough, rim, edgeAlpha) = (0, 0.24, 0.5, 0.55)
        case .matte:
            body = color ?? SIMD3(0.36, 0.33, 0.27)
            (metal, rough, rim, edgeAlpha) = (0, 0.8, 0.42, 0.6)
        case .glass:
            body = color.map { $0 * 0.8 } ?? SIMD3(0.5, 0.47, 0.38)
            (metal, rough, alpha, rim, edgeAlpha) = (0, 0.12, color == nil || tint == .white ? 0.08 : 0.24, 0.6, 0.7)
            rimColor = color.map { $0 * 0.75 + Self.gold * 0.35 } ?? Self.gold
        case .glow:
            let own = color ?? SIMD3(0.98, 0.74, 0.28)
            body = own * 0.2
            light = own * 0.82 + 0.05
            (metal, rough, alpha, rim, edgeAlpha) = (0, 1, 0.98, 0, 0)
        }
    }

    var glows: Bool { light != .zero }

    func toward(_ other: SolidFinish, _ share: Float) -> SolidFinish {
        guard share > 0 else { return self }
        guard share < 1 else { return other }
        func mix(_ a: Float, _ b: Float) -> Float { a + (b - a) * share }
        func mix(_ a: SIMD3<Float>, _ b: SIMD3<Float>) -> SIMD3<Float> { a + (b - a) * share }
        var mixed = self
        mixed.body = mix(body, other.body)
        mixed.metal = mix(metal, other.metal)
        mixed.rough = mix(rough, other.rough)
        mixed.alpha = mix(alpha, other.alpha)
        mixed.light = mix(light, other.light)
        mixed.rim = mix(rim, other.rim)
        mixed.rimColor = mix(rimColor, other.rimColor)
        mixed.edge = mix(edge, other.edge)
        mixed.edgeAlpha = mix(edgeAlpha, other.edgeAlpha)
        return mixed
    }
}

extension SolidTint {
    /// Muted, so real colours sit beside gold on black.
    var color: SIMD3<Float> {
        switch self {
        case .gold: SIMD3(0.83, 0.62, 0.18)
        case .white: SIMD3(0.70, 0.685, 0.65)
        case .gray: SIMD3(0.43, 0.42, 0.41)
        case .black: SIMD3(0.045, 0.045, 0.05)
        case .red: SIMD3(0.55, 0.12, 0.10)
        case .orange: SIMD3(0.78, 0.34, 0.09)
        case .yellow: SIMD3(0.90, 0.74, 0.28)
        case .green: SIMD3(0.27, 0.48, 0.23)
        case .teal: SIMD3(0.14, 0.50, 0.50)
        case .blue: SIMD3(0.12, 0.31, 0.58)
        case .purple: SIMD3(0.39, 0.25, 0.56)
        case .pink: SIMD3(0.80, 0.47, 0.48)
        case .brown: SIMD3(0.37, 0.23, 0.13)
        }
    }
}

extension SIMD3 where Scalar == Float {
    var nsColor: NSColor { NSColor(srgbRed: CGFloat(x), green: CGFloat(y), blue: CGFloat(z), alpha: 1) }
    var vector: SCNVector3 { SCNVector3(x, y, z) }
}

/// The shader pieces and the light every model shares.
@MainActor
enum SolidShading {
    /// Builds a part from its foot up, behind a bright line, and lights its rim.
    static let body: [SCNShaderModifierEntryPoint: String] = [
        .geometry: """
        #pragma arguments
        float liftFrom;
        float liftSize;
        #pragma varyings
        float lift;
        #pragma body
        out.lift = (_geometry.position.y - liftFrom) / liftSize;
        """,
        .surface: """
        #pragma arguments
        float built;
        float seen;
        float rim;
        float3 rimColor;
        float shade;
        float lit;
        float soft;
        #pragma varyings
        float lift;
        #pragma transparent
        #pragma body
        float front = built * 1.06 - in.lift;
        if (built < 0.999 && front < 0.0) { discard_fragment(); }
        float line = built < 0.999 ? smoothstep(0.06, 0.0, front) : 0.0;
        float facing = saturate(abs(dot(normalize(_surface.normal), normalize(_surface.view))));
        float turned = pow(1.0 - facing, 2.9);
        _surface.diffuse.rgb *= shade;
        _surface.emission.rgb *= shade;
        _surface.emission.rgb += rimColor * (turned * rim * shade + lit * (0.10 + turned * 0.9)) + float3(1.0, 0.82, 0.4) * line * 0.9;
        _surface.transparent.a = saturate(_surface.transparent.a + turned * rim * 0.75 * (1.0 - _surface.transparent.a) + line);
        // What glows has a bright heart and no hard edge.
        _surface.transparent.a *= mix(1.0, smoothstep(0.05, 0.85, facing), soft);
        _surface.emission.rgb += soft * pow(facing, 3.0) * float3(0.55, 0.42, 0.2) * shade;
        _surface.transparent.a *= seen;
        """,
    ]

    /// Lines of one width on the picture, whatever the distance. Each point comes twice, with the
    /// line's direction as its normal and its side in the first texture coordinate.
    static let line: [SCNShaderModifierEntryPoint: String] = [
        .geometry: """
        #pragma arguments
        float liftFrom;
        float liftSize;
        float thin;
        #pragma varyings
        float lift;
        float across;
        #pragma body
        out.lift = (_geometry.position.y - liftFrom) / liftSize;
        out.across = _geometry.texcoords[0].x;
        float4 at = scn_node.modelViewTransform * float4(_geometry.position.xyz, 1.0);
        float3 along = (scn_node.modelViewTransform * float4(_geometry.normal, 0.0)).xyz;
        float3 side = cross(along, at.xyz);
        float size = length(side);
        side = size > 1e-6 ? side / size : float3(0.0);
        at.xyz *= 0.9965;
        at.xyz += side * _geometry.texcoords[0].x * thin * 3.4 * -at.z;
        _geometry.position = scn_node.inverseModelViewTransform * at;
        """,
        .surface: """
        #pragma arguments
        float built;
        float seen;
        #pragma varyings
        float lift;
        float across;
        #pragma transparent
        #pragma body
        if (built < 0.999 && built * 1.06 < in.lift) { discard_fragment(); }
        // A crisp line in a faint glow.
        float off = abs(in.across);
        float halo = (1.0 - off) * (1.0 - off) * 0.2;
        _surface.transparent.a *= max(halo, 1.0 - smoothstep(0.22, 0.36, off)) * seen;
        """,
    ]

    /// Softboxes around the model: a warm key, a cool fill and gold strips behind, so metal and
    /// glass have something to reflect.
    static let surroundings: CGImage = {
        let size = CGSize(width: 1024, height: 512)
        let context = CGContext(
            data: nil, width: 1024, height: 512, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        func color(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
            CGColor(srgbRed: r, green: g, blue: b, alpha: a)
        }
        let sky = CGGradient(colorsSpace: nil, colors: [
            color(0.03, 0.028, 0.025), color(0.10, 0.095, 0.085), color(0.2, 0.19, 0.18),
        ] as CFArray, locations: [0, 0.5, 1])!
        context.drawLinearGradient(sky, start: .zero, end: CGPoint(x: 0, y: size.height), options: [])
        func glow(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ c: (CGFloat, CGFloat, CGFloat), _ strength: CGFloat) {
            for layer in 0..<14 {
                let spread = 1 + CGFloat(13 - layer) * 0.07
                context.setFillColor(color(c.0, c.1, c.2, strength * 0.16))
                let rect = CGRect(x: x - w * spread / 2, y: y - h * spread / 2, width: w * spread, height: h * spread)
                context.addPath(CGPath(roundedRect: rect, cornerWidth: min(rect.width, rect.height) * 0.3, cornerHeight: min(rect.width, rect.height) * 0.3, transform: nil))
                context.fillPath()
            }
        }
        glow(300, 390, 190, 130, (1, 0.95, 0.86), 1)
        glow(760, 330, 110, 190, (0.72, 0.82, 1), 0.6)
        glow(520, 480, 420, 40, (1, 0.97, 0.9), 0.8)
        glow(40, 270, 26, 260, (1, 0.76, 0.3), 0.9)
        glow(985, 270, 26, 260, (1, 0.76, 0.3), 0.9)
        glow(540, 110, 330, 50, (0.9, 0.62, 0.22), 0.35)
        let sharp = CIImage(cgImage: context.makeImage()!)
        let soft = sharp.clampedToExtent().applyingGaussianBlur(sigma: 16).cropped(to: sharp.extent)
        return CIContext().createCGImage(soft, from: sharp.extent) ?? context.makeImage()!
    }()

    /// A soft round light, for what glows and the stage under a model.
    static let halo: CGImage = {
        let context = CGContext(
            data: nil, width: 256, height: 256, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        let stops: [(CGFloat, CGFloat)] = [(0, 0.85), (0.2, 0.45), (0.45, 0.14), (0.75, 0.03), (1, 0)]
        let fade = CGGradient(
            colorsSpace: nil, colors: stops.map { CGColor(srgbRed: 1, green: 1, blue: 1, alpha: $0.1) } as CFArray,
            locations: stops.map(\.0))!
        let middle = CGPoint(x: 128, y: 128)
        context.drawRadialGradient(fade, startCenter: middle, startRadius: 0, endCenter: middle, endRadius: 128, options: [])
        return context.makeImage()!
    }()

    /// A ball's colour with areas painted on it, unrolled: 360 degrees wide and 180 high.
    static func painted(_ base: SIMD3<Float>, _ patches: [(outline: [SIMD2<Float>], color: SIMD3<Float>, share: CGFloat)]) -> CGImage {
        let (wide, tall) = (2048, 1024)
        let context = CGContext(
            data: nil, width: wide, height: tall, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        context.setFillColor(base.nsColor.cgColor)
        context.fill(CGRect(x: 0, y: 0, width: wide, height: tall))
        let unit = CGFloat(wide) / 360
        for patch in patches where patch.share > 0 {
            let line = SolidOutline.smooth(patch.outline, closed: true, steps: 6)
            // Drawn a turn to either side too, so an area may cross the back.
            for turn in [-360, 0, 360] as [CGFloat] {
                let path = CGMutablePath()
                path.addLines(between: line.map { CGPoint(x: (CGFloat($0.x) + 180 + turn) * unit, y: (CGFloat($0.y) + 90) * unit) })
                path.closeSubpath()
                context.addPath(path)
                context.setFillColor(patch.color.nsColor.withAlphaComponent(patch.share).cgColor)
                context.setStrokeColor((patch.color * 0.6 + SolidFinish.gold * 0.4).nsColor.withAlphaComponent(patch.share).cgColor)
                context.setLineWidth(3.5)
                context.drawPath(using: .fillStroke)
            }
        }
        return context.makeImage()!
    }
}

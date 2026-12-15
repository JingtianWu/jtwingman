import CoreGraphics
import Foundation
import Metal

/// The textures one model is drawn through at one size.
final class SolidCanvas {
    static let format = MTLPixelFormat.bgra8Unorm_srgb

    let size: (width: Int, height: Int)
    private let smooth: MTLTexture
    private let depth: MTLTexture
    let picture: MTLTexture?
    private let queue: MTLCommandQueue

    /// Fades a model out just inside its box, where a close view would cut it off.
    static let feather = makeFeather(CGColorSpaceCreateDeviceGray(), .none)
    static let edges = makeFeather(CGColorSpace(name: CGColorSpace.sRGB)!, .premultipliedLast)

    private static func makeFeather(_ space: CGColorSpace, _ alpha: CGImageAlphaInfo) -> CGImage {
        let (wide, tall) = (256, 160)
        let context = CGContext(
            data: nil, width: wide, height: tall, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: alpha.rawValue)!
        for step in 0..<8 {
            let level = CGFloat(step + 1) / 8
            context.setFillColor(alpha == .none ? CGColor(gray: level, alpha: 1) : CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 1))
            let rect = CGRect(x: step, y: step, width: wide - 2 * step, height: tall - 2 * step)
            if alpha != .none {
                context.clear(rect)
                context.setAlpha(level)
            }
            context.fill(rect)
        }
        return context.makeImage()!
    }

    /// `keepsPicture` makes room for a picture of its own; a display brings one for each frame.
    init?(_ queue: MTLCommandQueue, width: Int, height: Int, keepsPicture: Bool = true) {
        func texture(_ format: MTLPixelFormat, samples: Int, _ storage: MTLStorageMode) -> MTLTexture? {
            let wanted = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: width, height: height, mipmapped: false)
            wanted.usage = [.renderTarget, .shaderRead]
            wanted.storageMode = storage
            if samples > 1 {
                wanted.textureType = .type2DMultisample
                wanted.sampleCount = samples
                wanted.usage = .renderTarget
            }
            return queue.device.makeTexture(descriptor: wanted)
        }
        // Apple's chips keep what only lives within one pass on the chip itself.
        let passing: MTLStorageMode = queue.device.supportsFamily(.apple1) ? .memoryless : .private
        guard width > 0, height > 0, let smooth = texture(Self.format, samples: 4, passing),
              let depth = texture(.depth32Float, samples: 4, passing)
        else { return nil }
        let picture = keepsPicture ? texture(Self.format, samples: 1, queue.device.hasUnifiedMemory ? .shared : .managed) : nil
        (self.queue, self.smooth, self.depth, self.picture) = (queue, smooth, depth, picture)
        size = (width, height)
    }

    /// A pass that draws through this canvas into `texture`.
    func pass(into texture: MTLTexture, reverse: Bool) -> MTLRenderPassDescriptor {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = smooth
        pass.colorAttachments[0].resolveTexture = texture
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .multisampleResolve
        pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0)
        pass.depthAttachment.texture = depth
        pass.depthAttachment.loadAction = .clear
        pass.depthAttachment.storeAction = .dontCare
        pass.depthAttachment.clearDepth = reverse ? 0 : 1
        return pass
    }

    /// The scene as a picture, for a board drawn off screen.
    @MainActor
    func picture(of scene: SolidScene) -> CGImage? {
        guard let picture, let buffer = queue.makeCommandBuffer() else { return nil }
        scene.render(into: picture, through: self, with: buffer)
        if picture.storageMode == .managed, let copy = buffer.makeBlitCommandEncoder() {
            copy.synchronize(resource: picture)
            copy.endEncoding()
        }
        buffer.commit()
        buffer.waitUntilCompleted()
        let row = size.width * 4
        var bytes = Data(count: row * size.height)
        bytes.withUnsafeMutableBytes {
            picture.getBytes($0.baseAddress!, bytesPerRow: row, from: MTLRegionMake2D(0, 0, size.width, size.height), mipmapLevel: 0)
        }
        return CGDataProvider(data: bytes as CFData).flatMap {
            CGImage(
                width: size.width, height: size.height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: row,
                space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue),
                provider: $0, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        }
    }
}

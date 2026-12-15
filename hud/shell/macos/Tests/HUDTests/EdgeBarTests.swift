import AppKit
import XCTest
@testable import HUD

final class EdgeBarTests: XCTestCase {
    private static let states: [HudState] = [.connecting, .idle, .listening, .thinking, .speaking, .failed]

    @MainActor
    func testEachStateLooksDifferent() {
        for (index, state) in Self.states.enumerated() {
            for other in Self.states.dropFirst(index + 1) {
                XCTAssertNotEqual(EdgeBarLook(state), EdgeBarLook(other), "\(state) and \(other)")
            }
        }
    }

    /// The bar sits against its own edge, and a failure leaves its middle empty.
    @MainActor
    func testBarIsDrawnAgainstItsEdge() throws {
        for side in [HudSide.left, .right] {
            let edge = side == .left ? 1 : Int(EdgeBar.width) - 2
            let inner = side == .left ? Int(EdgeBar.width) - 1 : 0
            let idle = try draw(side: side, state: .idle)
            let middle = Int(EdgeBar.height) / 2
            XCTAssertEqual(try alpha(idle, x: edge, y: middle), 1, accuracy: 0.05)
            XCTAssertLessThan(try alpha(idle, x: inner, y: middle), 0.5)
            let failed = try draw(side: side, state: .failed)
            XCTAssertLessThan(try alpha(failed, x: side == .left ? 2 : Int(EdgeBar.width) - 3, y: middle), 0.5)
        }
    }

    @MainActor
    private func draw(side: HudSide, state: HudState) throws -> NSBitmapImageRep {
        let view = EdgeBarView(side: side, onClick: {})
        view.frame = NSRect(x: 0, y: 0, width: EdgeBar.width, height: EdgeBar.height)
        view.setState(state)
        // One pixel a point, whatever the display.
        let bitmap = try XCTUnwrap(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(EdgeBar.width), pixelsHigh: Int(EdgeBar.height),
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        view.cacheDisplay(in: view.bounds, to: bitmap)
        return bitmap
    }

    private func alpha(_ bitmap: NSBitmapImageRep, x: Int, y: Int) throws -> CGFloat {
        try XCTUnwrap(bitmap.colorAt(x: x, y: y)).alphaComponent
    }
}

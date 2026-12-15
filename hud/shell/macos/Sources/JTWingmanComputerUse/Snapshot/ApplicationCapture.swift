import AppKit
import CoreGraphics
@preconcurrency import ScreenCaptureKit

// Keep window selection shared by image capture, AX traversal, and stale-state checks.
func applicationCaptureWindows(
    records: [SnapshotWindowRecord], pid: pid_t, axWindowIDs: Set<CGWindowID>
) -> [SnapshotWindowRecord] {
    records.filter {
        $0.pid == pid && ($0.isOnScreen || axWindowIDs.contains($0.windowID))
            && $0.bounds.origin.x.isFinite && $0.bounds.origin.y.isFinite
            && $0.bounds.width.isFinite && $0.bounds.height.isFinite
            && $0.bounds.width > 1 && $0.bounds.height > 1
    }.sorted { $0.zIndex > $1.zIndex }
}

func validateApplicationCaptureWindows(
    _ windows: [SnapshotWindowRecord], current: [SnapshotWindowRecord]
) throws {
    guard let pid = windows.first?.pid else { return }
    let live = applicationCaptureWindows(
        records: current, pid: pid, axWindowIDs: Set(windows.map(\.windowID))
    )
    guard live.count == windows.count,
        zip(windows, live).allSatisfy({ before, after in
            before.windowID == after.windowID && before.pid == after.pid
                && before.bounds == after.bounds && before.layer == after.layer
                && before.isOnScreen == after.isOnScreen
        })
    else {
        throw ComputerUseError.stateUnavailable(
            "The app's windows changed after observation. Run `get_app_state` again."
        )
    }
}

// Subtract displays instead of summing their areas: mirrored displays can overlap.
func uncoveredCaptureRects(in bounds: CGRect, excluding displays: [CGRect]) -> [CGRect] {
    displays.reduce([bounds]) { remaining, display in
        remaining.flatMap { rect -> [CGRect] in
            let intersection = rect.intersection(display)
            guard !intersection.isNull, !intersection.isEmpty else { return [rect] }
            return [
                CGRect(x: rect.minX, y: rect.minY, width: rect.width,
                       height: intersection.minY - rect.minY),
                CGRect(x: rect.minX, y: intersection.maxY, width: rect.width,
                       height: rect.maxY - intersection.maxY),
                CGRect(x: rect.minX, y: intersection.minY,
                       width: intersection.minX - rect.minX, height: intersection.height),
                CGRect(x: intersection.maxX, y: intersection.minY,
                       width: rect.maxX - intersection.maxX, height: intersection.height),
            ].filter { !$0.isEmpty }
        }
    }
}

enum ApplicationCapture {
    static func pngResult(windows: [SnapshotWindowRecord]) -> WindowCapturePNGResult {
        do {
            return try BlockingAsyncBridge.run(timeout: screenshotCaptureTimeout) {
                try await capture(windows: windows)
            }
        } catch {
            return WindowCapturePNGResult(
                png: nil, windowBounds: nil, diagnostic: "app_capture_failed: \(error.localizedDescription)")
        }
    }

    private static func capture(windows: [SnapshotWindowRecord]) async throws -> WindowCapturePNGResult {
        guard let pid = windows.first?.pid else { throw WindowCaptureError.captureFailed("No app windows") }
        try validateApplicationCaptureWindows(windows, current: SnapshotWindowRecord.allWindows())
        let content = try await SCShareableContent.current
        guard let app = content.applications.first(where: { $0.processID == pid }) else {
            throw WindowCaptureError.captureFailed("App process is no longer available")
        }
        let bounds = windows.reduce(CGRect.null) { $0.union($1.bounds) }.integral
        let scale = min(1, screenshotResultMaxDimension / max(bounds.width, bounds.height))
        guard
            let context = CGContext(
                data: nil, width: max(1, Int(ceil(bounds.width * scale))),
                height: max(1, Int(ceil(bounds.height * scale))), bitsPerComponent: 8, bytesPerRow: 0,
                space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
        else { throw WindowCaptureError.captureFailed("Cannot allocate app image") }
        context.scaleBy(x: CGFloat(context.width) / bounds.width, y: CGFloat(context.height) / bounds.height)
        func destination(_ rect: CGRect) -> CGRect {
            CGRect(
                x: rect.minX - bounds.minX, y: bounds.maxY - rect.maxY, width: rect.width, height: rect.height
            )
        }
        func configuration(_ rect: CGRect) -> SCStreamConfiguration {
            let configuration = SCStreamConfiguration()
            configuration.width = max(1, Int(ceil(rect.width * scale)))
            configuration.height = max(1, Int(ceil(rect.height * scale)))
            configuration.showsCursor = false
            configuration.scalesToFit = true
            configuration.destinationRect = CGRect(
                x: 0, y: 0, width: configuration.width, height: configuration.height)
            configuration.ignoreShadowsDisplay = true
            configuration.ignoreShadowsSingleWindow = true
            configuration.ignoreGlobalClipSingleWindow = true
            return configuration
        }
        // Independent captures supply off-display pixels and windows hidden by the app.
        for window in windows.reversed() {
            let uncovered = uncoveredCaptureRects(
                in: window.bounds,
                excluding: window.isOnScreen ? content.displays.map(\.frame) : []
            )
            guard !uncovered.isEmpty else { continue }
            let captured = try await WindowCapture.captureImage(
                windowID: window.windowID, pid: pid, bounds: window.bounds
            )
            guard captured.windowBounds == window.bounds else {
                throw ComputerUseError.stateUnavailable(
                    "The app's window moved during capture. Run `get_app_state` again.")
            }
            context.saveGState()
            context.clip(to: uncovered.map(destination))
            context.draw(captured.image, in: destination(window.bounds))
            context.restoreGState()
        }
        // Filter before capture: unrelated covering applications never enter the image.
        var capturedDisplayBounds: [CGRect] = []
        for display in content.displays
        where windows.contains(where: { $0.isOnScreen && $0.bounds.intersects(display.frame) }) {
            let rect = bounds.intersection(display.frame)
            guard !rect.isNull, !rect.isEmpty else { continue }
            let uncovered = uncoveredCaptureRects(in: rect, excluding: capturedDisplayBounds)
            guard !uncovered.isEmpty else { continue }
            let config = configuration(rect)
            config.sourceRect = rect.offsetBy(dx: -display.frame.minX, dy: -display.frame.minY)
            if #available(macOS 14.2, *) { config.includeChildWindows = true }
            let image = try await SCScreenshotManager.captureImage(
                contentFilter: SCContentFilter(display: display, including: [app], exceptingWindows: []),
                configuration: config
            )
            context.saveGState()
            context.clip(to: uncovered.map(destination))
            context.draw(image, in: destination(rect))
            context.restoreGState()
            capturedDisplayBounds.append(rect)
        }
        try validateApplicationCaptureWindows(windows, current: SnapshotWindowRecord.allWindows())
        guard let image = context.makeImage(), let png = boundedScreenshotPNG(for: image) else {
            throw WindowCaptureError.captureFailed("Cannot encode app image")
        }
        return WindowCapturePNGResult(png: png, windowBounds: bounds, diagnostic: nil)
    }
}

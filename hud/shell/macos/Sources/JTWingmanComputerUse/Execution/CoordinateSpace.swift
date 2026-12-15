import AppKit
import CoreGraphics

private let screenshotFrameScaleTolerance = 0.03
private let liveWindowSizeTolerance: CGFloat = 1

struct ValidatedScreenshotWindowFrame: Equatable {
    let coordinateBounds: CGRect
    let liveBounds: CGRect
}

struct ResolvedScreenshotPoint: Equatable, Sendable {
    let windowLocalPoint: CGPoint
    let screenPoint: CGPoint
}

func resolveScreenshotPoint(
    _ point: CGPoint,
    screenshotPixelSize: CGSize,
    windowBounds: CGRect,
    actionDescription: String,
    coordinateDescription: String,
    inputWindowBounds: CGRect? = nil
) throws -> ResolvedScreenshotPoint {
    guard point.x.isFinite,
          point.y.isFinite,
          screenshotPixelSize.width.isFinite,
          screenshotPixelSize.height.isFinite,
          screenshotPixelSize.width > 0,
          screenshotPixelSize.height > 0,
          windowBounds.origin.x.isFinite,
          windowBounds.origin.y.isFinite,
          windowBounds.width.isFinite,
          windowBounds.height.isFinite,
          windowBounds.width > 0,
          windowBounds.height > 0
    else {
        throw ComputerUseError.invalidArguments(
            "\(actionDescription) requires finite coordinates, screenshot dimensions, and window bounds."
        )
    }

    guard point.x >= 0,
          point.y >= 0,
          point.x < screenshotPixelSize.width,
          point.y < screenshotPixelSize.height
    else {
        throw ComputerUseError.invalidArguments(
            "\(coordinateDescription) coordinates are outside the screenshot bounds."
        )
    }

    let windowLocalPoint = screenshotPixelToWindowPoint(
        point,
        screenshotPixelSize: screenshotPixelSize,
        windowBounds: windowBounds
    )
    let localBounds = CGRect(origin: .zero, size: windowBounds.size)
    guard localBounds.contains(windowLocalPoint) else {
        throw ComputerUseError.invalidArguments(
            "\(coordinateDescription) coordinates do not resolve inside the snapshot window bounds."
        )
    }

    let screenPoint = windowPointToGlobalPoint(windowLocalPoint, windowBounds: windowBounds)
    guard windowBounds.contains(screenPoint) else {
        throw ComputerUseError.invalidArguments(
            "\(coordinateDescription) coordinates do not resolve inside the target window."
        )
    }

    return ResolvedScreenshotPoint(
        windowLocalPoint: inputWindowBounds.map {
            CGPoint(x: screenPoint.x - $0.minX, y: screenPoint.y - $0.minY)
        } ?? windowLocalPoint,
        screenPoint: screenPoint
    )
}

func screenshotFrameIsCoherent(
    screenshotPixelSize: CGSize,
    windowBounds: CGRect?
) -> Bool {
    guard let windowBounds,
          screenshotPixelSize.width.isFinite,
          screenshotPixelSize.height.isFinite,
          screenshotPixelSize.width > 0,
          screenshotPixelSize.height > 0,
          windowBounds.origin.x.isFinite,
          windowBounds.origin.y.isFinite,
          windowBounds.width.isFinite,
          windowBounds.height.isFinite,
          windowBounds.width > 0,
          windowBounds.height > 0
    else {
        return false
    }

    let scaleX = screenshotPixelSize.width / windowBounds.width
    let scaleY = screenshotPixelSize.height / windowBounds.height
    guard scaleX.isFinite,
          scaleY.isFinite,
          scaleX > 0,
          scaleY > 0,
          abs(scaleX - scaleY) <= screenshotFrameScaleTolerance
    else {
        return false
    }

    return true
}

func screenshotPixelFrame(
    for windowLocalFrame: CGRect,
    screenshotPixelSize: CGSize,
    windowBounds: CGRect
) -> CGRect? {
    guard screenshotFrameIsCoherent(
        screenshotPixelSize: screenshotPixelSize,
        windowBounds: windowBounds
    ),
    windowLocalFrame.origin.x.isFinite,
    windowLocalFrame.origin.y.isFinite,
    windowLocalFrame.width.isFinite,
    windowLocalFrame.height.isFinite,
    windowLocalFrame.width > 0,
    windowLocalFrame.height > 0
    else {
        return nil
    }

    let scaleX = screenshotPixelSize.width / windowBounds.width
    let scaleY = screenshotPixelSize.height / windowBounds.height
    let frame = CGRect(
        x: windowLocalFrame.origin.x * scaleX,
        y: windowLocalFrame.origin.y * scaleY,
        width: windowLocalFrame.width * scaleX,
        height: windowLocalFrame.height * scaleY
    )
    let visibleFrame = frame.intersection(
        CGRect(origin: .zero, size: screenshotPixelSize)
    )
    guard !visibleFrame.isNull,
          !visibleFrame.isEmpty,
          visibleFrame.origin.x.isFinite,
          visibleFrame.origin.y.isFinite,
          visibleFrame.width.isFinite,
          visibleFrame.height.isFinite
    else {
        return nil
    }

    return visibleFrame
}

func validateLiveScreenshotWindowFrame(
    screenshotPixelSize: CGSize,
    snapshotWindowBounds: CGRect,
    windowID: CGWindowID,
    pid: pid_t,
    liveWindow: SnapshotWindowRecord?
) throws -> ValidatedScreenshotWindowFrame {
    guard screenshotFrameIsCoherent(
        screenshotPixelSize: screenshotPixelSize,
        windowBounds: snapshotWindowBounds
    ) else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot has no valid screenshot coordinate frame. Run `get_app_state` again."
        )
    }

    let liveWindow = try validateLiveTargetWindow(
        snapshotWindowBounds: snapshotWindowBounds,
        windowID: windowID,
        pid: pid,
        liveWindow: liveWindow
    )

    return ValidatedScreenshotWindowFrame(
        coordinateBounds: CGRect(origin: liveWindow.bounds.origin, size: snapshotWindowBounds.size),
        liveBounds: liveWindow.bounds
    )
}

func validateLiveTargetWindow(
    snapshotWindowBounds: CGRect,
    windowID: CGWindowID,
    pid: pid_t,
    liveWindow: SnapshotWindowRecord?
) throws -> SnapshotWindowRecord {
    guard snapshotWindowBounds.origin.x.isFinite,
          snapshotWindowBounds.origin.y.isFinite,
          snapshotWindowBounds.width.isFinite,
          snapshotWindowBounds.height.isFinite,
          snapshotWindowBounds.width > 0,
          snapshotWindowBounds.height > 0,
          let liveWindow,
          liveWindow.windowID == windowID,
          liveWindow.pid == pid,
          liveWindow.isOnScreen,
          liveWindow.bounds.origin.x.isFinite,
          liveWindow.bounds.origin.y.isFinite,
          liveWindow.bounds.width.isFinite,
          liveWindow.bounds.height.isFinite,
          liveWindow.bounds.width > 0,
          liveWindow.bounds.height > 0
    else {
        throw ComputerUseError.stateUnavailable(
            "The target window is stale, off-screen, or no longer owned by the target app. Run `get_app_state` again."
        )
    }

    guard abs(liveWindow.bounds.width - snapshotWindowBounds.width) <= liveWindowSizeTolerance,
          abs(liveWindow.bounds.height - snapshotWindowBounds.height) <= liveWindowSizeTolerance
    else {
        throw ComputerUseError.stateUnavailable(
            "The target window was resized after the screenshot was captured (snapshot \(snapshotWindowBounds.width)x\(snapshotWindowBounds.height), live \(liveWindow.bounds.width)x\(liveWindow.bounds.height)). Run `get_app_state` again before using screenshot coordinates."
        )
    }

    return liveWindow
}

func validateLiveTargetWindow(snapshot: AppSnapshot) throws -> SnapshotWindowRecord {
    guard let snapshotWindowBounds = snapshot.windowBounds,
          let windowID = snapshot.targetWindowID
    else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot has no current target window. Run `get_app_state` again."
        )
    }

    return try validateLiveTargetWindow(
        snapshotWindowBounds: snapshotWindowBounds,
        windowID: windowID,
        pid: snapshot.app.pid,
        liveWindow: SnapshotWindowRecord.current(windowID: windowID)
    )
}

func validateLiveScreenshotWindowFrame(
    snapshot: AppSnapshot,
    screenshotPixelSize: CGSize
) throws -> ValidatedScreenshotWindowFrame {
    guard let snapshotWindowBounds = snapshot.windowBounds,
          let windowID = snapshot.targetWindowID
    else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot has no current target window. Run `get_app_state` again."
        )
    }

    if !snapshot.applicationWindows.isEmpty {
        try validateApplicationCaptureWindows(snapshot.applicationWindows, current: SnapshotWindowRecord.allWindows())
        guard let bounds = snapshot.captureBounds,
              screenshotFrameIsCoherent(screenshotPixelSize: screenshotPixelSize, windowBounds: bounds) else {
            throw ComputerUseError.stateUnavailable("The app capture has no valid coordinate frame. Run `get_app_state` again.")
        }
        return ValidatedScreenshotWindowFrame(coordinateBounds: bounds, liveBounds: snapshotWindowBounds)
    }
    return try validateLiveScreenshotWindowFrame(
        screenshotPixelSize: screenshotPixelSize,
        snapshotWindowBounds: snapshotWindowBounds,
        windowID: windowID,
        pid: snapshot.app.pid,
        liveWindow: SnapshotWindowRecord.current(windowID: windowID)
    )
}

struct VisualCursorTarget: Equatable {
    let point: CGPoint
    let window: CursorTargetWindow?
}

struct VisualCursorScreenMapping: Equatable {
    let screenStateFrame: CGRect
    let appKitFrame: CGRect
}

struct CursorTargetWindow: Equatable, Sendable {
    let windowID: CGWindowID
    let layer: Int
}

func currentVisualCursorScreenMappings() -> [VisualCursorScreenMapping] {
    NSScreen.screens.compactMap { screen in
        guard let screenNumber = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber else {
            return nil
        }

        return VisualCursorScreenMapping(
            screenStateFrame: CGDisplayBounds(CGDirectDisplayID(screenNumber.uint32Value)),
            appKitFrame: screen.frame
        )
    }
}

func screenshotPixelScale(
    screenshotPixelSize: CGSize?,
    windowBounds: CGRect?
) -> CGSize {
    guard
        let screenshotPixelSize,
        let windowBounds,
        windowBounds.width > 0,
        windowBounds.height > 0,
        screenshotPixelSize.width > 0,
        screenshotPixelSize.height > 0
    else {
        return CGSize(width: 1, height: 1)
    }

    return CGSize(
        width: screenshotPixelSize.width / windowBounds.width,
        height: screenshotPixelSize.height / windowBounds.height
    )
}

func screenshotPixelToWindowPoint(
    _ point: CGPoint,
    screenshotPixelSize: CGSize?,
    windowBounds: CGRect?
) -> CGPoint {
    let scale = screenshotPixelScale(
        screenshotPixelSize: screenshotPixelSize,
        windowBounds: windowBounds
    )
    return CGPoint(
        x: point.x / scale.width,
        y: point.y / scale.height
    )
}

func windowRelativeFrame(elementFrame: CGRect, windowBounds: CGRect) -> CGRect {
    CGRect(
        x: elementFrame.minX - windowBounds.minX,
        y: elementFrame.minY - windowBounds.minY,
        width: elementFrame.width,
        height: elementFrame.height
    )
}

func windowPointToGlobalPoint(_ point: CGPoint, windowBounds: CGRect) -> CGPoint {
    CGPoint(x: windowBounds.minX + point.x, y: windowBounds.minY + point.y)
}

func screenStatePointToAppKitGlobalPoint(
    fromScreenStatePoint point: CGPoint,
    screenMappings: [VisualCursorScreenMapping]
) -> CGPoint {
    guard let mapping = screenMappings.first(where: { $0.screenStateFrame.contains(point) }) else {
        return point
    }

    let localX = point.x - mapping.screenStateFrame.minX
    let localY = point.y - mapping.screenStateFrame.minY

    return CGPoint(
        x: mapping.appKitFrame.minX + localX,
        y: mapping.appKitFrame.maxY - localY
    )
}

func makeVisualCursorTarget(
    at point: CGPoint,
    targetWindowID: CGWindowID?,
    targetWindowLayer: Int?,
    screenMappings: [VisualCursorScreenMapping]
) -> VisualCursorTarget {
    VisualCursorTarget(
        point: screenStatePointToAppKitGlobalPoint(
            fromScreenStatePoint: point,
            screenMappings: screenMappings
        ),
        window: targetWindowID.map { CursorTargetWindow(windowID: $0, layer: targetWindowLayer ?? 0) }
    )
}

func makeVisualCursorTarget(
    localFrame: CGRect?,
    windowBounds: CGRect?,
    targetWindowID: CGWindowID?,
    targetWindowLayer: Int?,
    screenMappings: [VisualCursorScreenMapping]
) -> VisualCursorTarget? {
    guard let localFrame, let windowBounds else {
        return nil
    }

    let point = CGPoint(
        x: windowBounds.minX + localFrame.midX,
        y: windowBounds.minY + localFrame.midY
    )
    return makeVisualCursorTarget(
        at: point,
        targetWindowID: targetWindowID,
        targetWindowLayer: targetWindowLayer,
        screenMappings: screenMappings
    )
}

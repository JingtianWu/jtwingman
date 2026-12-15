import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

enum ScrollResolvedTarget {
    case element(record: ElementRecord, handle: String)
    case coordinates(CGPoint)

    var kind: String {
        switch self {
        case .element: "element"
        case .coordinates: "coordinates"
        }
    }
}

enum ScrollEffect: String, Equatable, Sendable {
    case confirmed
    case partial
    case unverifiable
    case noEffect = "no_effect"
}

enum ScrollDeliveryRoute: String, Equatable, Sendable {
    case pixel
    case lineCompat = "line_compat"
}

struct ScrollDispatchResult: Equatable, Sendable {
    let effect: ScrollEffect
    let route: ScrollDeliveryRoute
    let deliveredUnit: String
    let approximate: Bool
    let boundary: Bool?
}

enum ScrollAxis: Hashable, Sendable {
    case horizontal
    case vertical
}

struct ScrollAxisReading: Equatable, Sendable {
    let value: Double
    let minimum: Double
    let maximum: Double

    var tolerance: Double {
        max(abs(maximum - minimum) * 0.000_001, 0.000_000_001)
    }

    func hasSameRange(as other: ScrollAxisReading) -> Bool {
        abs(minimum - other.minimum) <= tolerance
            && abs(maximum - other.maximum) <= tolerance
    }
}

enum ScrollAxisEffect: Equatable, Sendable {
    case moved
    case boundary
    case noEffect
    case ambiguous
    case unavailable
}

struct ScrollObservationAssessment: Equatable, Sendable {
    let effect: ScrollEffect
    let axisEffects: [ScrollAxis: ScrollAxisEffect]
    let boundary: Bool?
}

struct ScrollMovementObserver {
    private struct AxisObserver {
        let initial: ScrollAxisReading
        let read: () -> ScrollAxisReading?
    }

    private let observers: [ScrollAxis: AxisObserver]

    fileprivate init?(scrollbars: [ScrollAxis: AXUIElement]) {
        let firstReadings = scrollbars.compactMapValues(liveScrollAxisReading)
        guard !firstReadings.isEmpty else { return nil }
        Thread.sleep(forTimeInterval: 0.005)

        var stable: [ScrollAxis: AxisObserver] = [:]
        for (axis, scrollbar) in scrollbars {
            guard let first = firstReadings[axis],
                  let second = liveScrollAxisReading(scrollbar),
                  first.hasSameRange(as: second),
                  abs(first.value - second.value) <= first.tolerance
            else {
                continue
            }

            stable[axis] = AxisObserver(
                initial: second,
                read: { liveScrollAxisReading(scrollbar) }
            )
        }
        guard !stable.isEmpty else { return nil }
        observers = stable
    }

    func assess(deltaX: Int32, deltaY: Int32) -> ScrollObservationAssessment {
        var initial: [ScrollAxis: ScrollAxisReading] = [:]
        var current: [ScrollAxis: ScrollAxisReading] = [:]
        for (axis, observer) in observers {
            initial[axis] = observer.initial
            current[axis] = observer.read()
        }
        return assessScrollObservation(
            initial: initial,
            current: current,
            deltaX: deltaX,
            deltaY: deltaY
        )
    }
}

enum ScrollAction {
    static func validateRequest(
        elementIndex: String?,
        x: Double?,
        y: Double?,
        deltaX: Int32,
        deltaY: Int32
    ) throws {
        let hasElement = elementIndex != nil
        let hasX = x != nil
        let hasY = y != nil

        guard hasX == hasY else {
            throw ComputerUseError.invalidArguments("Provide both x and y together, not just one.")
        }
        guard hasElement != hasX else {
            if hasElement {
                throw ComputerUseError.invalidArguments("Provide either an element reference or (x, y), not both.")
            }
            throw ComputerUseError.invalidArguments("Provide element_token, or snapshot_id together with element_index, or (x, y) to address the scroll target.")
        }
        if let x, !x.isFinite {
            throw ComputerUseError.invalidArguments("Scroll coordinates must be finite.")
        }
        if let y, !y.isFinite {
            throw ComputerUseError.invalidArguments("Scroll coordinates must be finite.")
        }
        guard deltaX != 0 || deltaY != 0 else {
            throw ComputerUseError.invalidArguments("delta_x and delta_y cannot both be zero.")
        }
    }

    static func perform(
        target: ScrollResolvedTarget,
        deltaX: Int32,
        deltaY: Int32,
        snapshot: AppSnapshot,
        observePostAction: Bool
    ) throws -> ComputerUseActionOutcome {
        let resolved = try resolveTarget(target, snapshot: snapshot)
        let observer = resolved.accessibilityElement.flatMap {
            movementObserver(
                target: $0,
                windowID: resolved.windowID,
                deltaX: deltaX,
                deltaY: deltaY
            )
        }
        let cursorTarget = makeVisualCursorTarget(
            at: resolved.point.screenPoint,
            targetWindowID: resolved.windowID,
            targetWindowLayer: snapshot.targetWindowLayer,
            screenMappings: currentVisualCursorScreenMappings()
        )
        moveCursor(to: cursorTarget)

        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        let actionResult = Result {
            try performWithOptionalPostActionWindowObservation(
                enabled: observePostAction,
                targetPid: snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "scroll.synthetic_events"
            ) {
                try InputSimulation.scrollTargeted(
                    at: resolved.point.screenPoint,
                    windowLocalPoint: resolved.point.windowLocalPoint,
                    windowBounds: resolved.liveWindowBounds,
                    windowID: resolved.windowID,
                    pid: snapshot.app.pid,
                    deltaX: deltaX,
                    deltaY: deltaY,
                    movementObserver: observer
                )
            }
        }

        do {
            let (dispatch, resultSuffix) = try actionResult.get()
            settleCursor(at: cursorTarget)
            return outcome(
                dispatch: dispatch,
                targetKind: target.kind,
                deltaX: deltaX,
                deltaY: deltaY,
                resultSuffix: resultSuffix
            )
        } catch {
            settleCursor(at: cursorTarget)
            throw error
        }
    }

    private struct ResolvedTarget {
        let point: ResolvedScreenshotPoint
        let liveWindowBounds: CGRect
        let windowID: CGWindowID
        let accessibilityElement: AXUIElement?
    }

    private static func resolveTarget(
        _ target: ScrollResolvedTarget,
        snapshot: AppSnapshot
    ) throws -> ResolvedTarget {
        switch target {
        case .coordinates(let point):
            guard let screenshotPixelSize = snapshot.screenshotPixelSize
                ?? snapshot.screenshotPNGData.flatMap(pngPixelSize)
            else {
                throw ComputerUseError.stateUnavailable(
                    "Snapshot has no screenshot dimensions for coordinate scroll; run `get_app_state` again."
                )
            }
            let liveFrame = try validateLiveScreenshotWindowFrame(
                snapshot: snapshot,
                screenshotPixelSize: screenshotPixelSize
            )
            guard let windowID = snapshot.targetWindowID else {
                preconditionFailure("Live screenshot frame validation requires a target window.")
            }
            let resolved = try resolveScreenshotPoint(
                point,
                screenshotPixelSize: screenshotPixelSize,
                windowBounds: liveFrame.coordinateBounds,
                actionDescription: "Coordinate scroll",
                coordinateDescription: "Scroll",
                inputWindowBounds: liveFrame.liveBounds
            )
            return ResolvedTarget(
                point: resolved,
                liveWindowBounds: liveFrame.liveBounds,
                windowID: windowID,
                accessibilityElement: accessibilityElement(
                    at: resolved.screenPoint,
                    pid: snapshot.app.pid
                )
            )

        case .element(let record, _):
            guard let element = record.element else {
                throw ComputerUseError.stateUnavailable(
                    "The resolved scroll element has no backing accessibility object. Run `get_app_state` again."
                )
            }
            let liveWindow = try validateLiveTargetWindow(snapshot: snapshot)
            guard let currentFrame = resolveLocalFrame(of: element, windowBounds: liveWindow.bounds),
                  currentFrame.origin.x.isFinite,
                  currentFrame.origin.y.isFinite,
                  currentFrame.width.isFinite,
                  currentFrame.height.isFinite,
                  currentFrame.width > 0,
                  currentFrame.height > 0
            else {
                throw ComputerUseError.stateUnavailable(
                    "The scroll element has no finite live frame. Run `get_app_state` again and use screenshot coordinates."
                )
            }

            let localWindowBounds = CGRect(origin: .zero, size: liveWindow.bounds.size)
            guard let localPoint = visibleScrollTargetPoint(
                elementFrame: currentFrame,
                windowBounds: localWindowBounds
            ) else {
                throw ComputerUseError.stateUnavailable(
                    "The scroll element is wholly outside the target window. Run `get_app_state` again and use screenshot coordinates."
                )
            }

            return ResolvedTarget(
                point: ResolvedScreenshotPoint(
                    windowLocalPoint: localPoint,
                    screenPoint: windowPointToGlobalPoint(localPoint, windowBounds: liveWindow.bounds)
                ),
                liveWindowBounds: liveWindow.bounds,
                windowID: liveWindow.windowID,
                accessibilityElement: element
            )
        }
    }

    private static func movementObserver(
        target: AXUIElement,
        windowID: CGWindowID,
        deltaX: Int32,
        deltaY: Int32
    ) -> ScrollMovementObserver? {
        let requestedAxes = Set(requestedScrollAxes(deltaX: deltaX, deltaY: deltaY).map(\.0))
        var scrollbars: [ScrollAxis: AXUIElement] = [:]
        var current = target

        for _ in 0..<40 {
            collectScrollbars(on: current, requestedAxes: requestedAxes, into: &scrollbars)

            if liveAXString(current, attribute: kAXRoleAttribute as String) == kAXWindowRole as String {
                guard AccessibilitySnapshotBuilder.windowID(of: current) == windowID else {
                    return nil
                }
                return ScrollMovementObserver(scrollbars: scrollbars)
            }

            guard let parent = liveAXElement(current, attribute: kAXParentAttribute as String) else {
                return nil
            }
            current = parent
        }
        return nil
    }

    private static func collectScrollbars(
        on element: AXUIElement,
        requestedAxes: Set<ScrollAxis>,
        into scrollbars: inout [ScrollAxis: AXUIElement]
    ) {
        let role = liveAXString(element, attribute: kAXRoleAttribute as String)
        if role == kAXScrollBarRole as String,
           let orientation = liveAXString(element, attribute: kAXOrientationAttribute as String)
        {
            if orientation == kAXVerticalOrientationValue as String,
               requestedAxes.contains(.vertical),
               scrollbars[.vertical] == nil
            {
                scrollbars[.vertical] = element
            } else if orientation == kAXHorizontalOrientationValue as String,
                      requestedAxes.contains(.horizontal),
                      scrollbars[.horizontal] == nil
            {
                scrollbars[.horizontal] = element
            }
        }

        if requestedAxes.contains(.vertical), scrollbars[.vertical] == nil,
           let scrollbar = liveAXElement(element, attribute: kAXVerticalScrollBarAttribute as String)
        {
            scrollbars[.vertical] = scrollbar
        }
        if requestedAxes.contains(.horizontal), scrollbars[.horizontal] == nil,
           let scrollbar = liveAXElement(element, attribute: kAXHorizontalScrollBarAttribute as String)
        {
            scrollbars[.horizontal] = scrollbar
        }
    }

    private static func accessibilityElement(at point: CGPoint, pid: pid_t) -> AXUIElement? {
        let application = AXUIElementCreateApplication(pid)
        var element: AXUIElement?
        let result = AXUIElementCopyElementAtPosition(
            application,
            Float(point.x),
            Float(point.y),
            &element
        )
        return result == .success ? element : nil
    }

    static func outcome(
        dispatch: ScrollDispatchResult,
        targetKind: String,
        deltaX: Int32,
        deltaY: Int32,
        resultSuffix: String
    ) -> ComputerUseActionOutcome {
        var structured: [String: ToolResultStructuredValue] = [
            "effect": .string(dispatch.effect.rawValue),
            "route": .string(dispatch.route.rawValue),
            "verified": .bool(
                dispatch.effect == .confirmed || dispatch.effect == .partial
            ),
            "verification_method": .string(
                dispatch.effect == .confirmed || dispatch.effect == .partial
                    ? "accessibility_scrollbar_readback"
                    : "none"
            ),
            "delivery": .object(["mode": .string("background")]),
            "target": .string(targetKind),
            "requested_delta": .object([
                "x": .integer(Int64(deltaX)),
                "y": .integer(Int64(deltaY)),
            ]),
            "delivered_unit": .string(dispatch.deliveredUnit),
            "approximate": .bool(dispatch.approximate),
        ]
        if let boundary = dispatch.boundary {
            structured["boundary"] = .bool(boundary)
        }

        let detail: String
        switch dispatch.effect {
        case .confirmed:
            detail = dispatch.boundary == true
                ? "Scroll target is already at the requested boundary."
                : "Scroll movement confirmed."
        case .partial:
            detail = "Scroll movement was confirmed on only part of the requested vector."
        case .unverifiable:
            detail = "Scroll dispatched in the background; movement could not be independently verified."
        case .noEffect:
            detail = "Scroll produced no movement on an observable target that was not at the requested boundary."
        }

        return ComputerUseActionOutcome(
            detail: detail,
            resultSuffix: resultSuffix,
            structuredContent: structured,
            isError: dispatch.effect == .noEffect
        )
    }

    private static func moveCursor(to target: VisualCursorTarget?) {
        guard let target else { return }
        VisualCursorSupport.performOnMain {
            SoftwareCursorOverlay.moveCursor(to: target.point, in: target.window)
        }
    }

    private static func settleCursor(at target: VisualCursorTarget?) {
        guard let target else { return }
        VisualCursorSupport.performOnMain {
            SoftwareCursorOverlay.settle(at: target.point, in: target.window)
        }
    }
}

func visibleScrollTargetPoint(
    elementFrame: CGRect,
    windowBounds: CGRect
) -> CGPoint? {
    let visibleFrame = elementFrame.intersection(windowBounds)
    guard !visibleFrame.isNull,
          !visibleFrame.isEmpty,
          visibleFrame.origin.x.isFinite,
          visibleFrame.origin.y.isFinite,
          visibleFrame.width.isFinite,
          visibleFrame.height.isFinite
    else {
        return nil
    }
    return CGPoint(x: visibleFrame.midX, y: visibleFrame.midY)
}

func requestedScrollAxes(deltaX: Int32, deltaY: Int32) -> [(ScrollAxis, Int32)] {
    var requested: [(ScrollAxis, Int32)] = []
    if deltaX != 0 {
        requested.append((.horizontal, deltaX))
    }
    if deltaY != 0 {
        requested.append((.vertical, deltaY))
    }
    return requested
}

func lineCompatibilityDelta(
    deltaX: Int32,
    deltaY: Int32,
    assessment: ScrollObservationAssessment
) -> (x: Int32, y: Int32)? {
    let axes = requestedScrollAxes(deltaX: deltaX, deltaY: deltaY)
    guard assessment.effect == .noEffect,
          axes.count == 1,
          let (axis, delta) = axes.first,
          assessment.axisEffects[axis] == .noEffect,
          abs(Int64(delta)) >= 120
    else {
        return nil
    }

    let magnitude = Int32(min(10, max(1, (abs(Int64(delta)) + 60) / 120)))
    let signedMagnitude = delta > 0 ? magnitude : -magnitude
    return axis == .horizontal
        ? (x: signedMagnitude, y: 0)
        : (x: 0, y: signedMagnitude)
}

func assessScrollObservation(
    initial: [ScrollAxis: ScrollAxisReading],
    current: [ScrollAxis: ScrollAxisReading],
    deltaX: Int32,
    deltaY: Int32
) -> ScrollObservationAssessment {
    let requested = requestedScrollAxes(deltaX: deltaX, deltaY: deltaY)
    var effects: [ScrollAxis: ScrollAxisEffect] = [:]

    for (axis, delta) in requested {
        guard let first = initial[axis],
              let latest = current[axis],
              first.hasSameRange(as: latest)
        else {
            effects[axis] = .unavailable
            continue
        }

        let tolerance = first.tolerance
        let movement = latest.value - first.value
        if abs(movement) > tolerance {
            effects[axis] = (delta > 0 && movement > 0) || (delta < 0 && movement < 0)
                ? .moved
                : .ambiguous
        } else if delta > 0, latest.value >= latest.maximum - tolerance {
            effects[axis] = .boundary
        } else if delta < 0, latest.value <= latest.minimum + tolerance {
            effects[axis] = .boundary
        } else {
            effects[axis] = .noEffect
        }
    }

    let values = Array(effects.values)
    let effect: ScrollEffect
    if !values.isEmpty, values.allSatisfy({ $0 == .moved || $0 == .boundary }) {
        effect = .confirmed
    } else if values.contains(where: { $0 == .moved || $0 == .boundary }) {
        effect = .partial
    } else if !values.isEmpty, values.allSatisfy({ $0 == .noEffect }) {
        effect = .noEffect
    } else {
        effect = .unverifiable
    }

    let boundary: Bool? = values.allSatisfy({ $0 != .unavailable && $0 != .ambiguous })
        ? values.contains(.boundary)
        : nil
    return ScrollObservationAssessment(
        effect: effect,
        axisEffects: effects,
        boundary: boundary
    )
}

private func liveScrollAxisReading(_ scrollbar: AXUIElement) -> ScrollAxisReading? {
    guard let value = liveAXNumber(scrollbar, attribute: kAXValueAttribute as String),
          value.isFinite
    else {
        return nil
    }

    let explicitMinimum = liveAXNumber(scrollbar, attribute: kAXMinValueAttribute as String)
    let explicitMaximum = liveAXNumber(scrollbar, attribute: kAXMaxValueAttribute as String)
    let bounds: (minimum: Double, maximum: Double)?
    if let explicitMinimum, let explicitMaximum {
        bounds = (explicitMinimum, explicitMaximum)
    } else if explicitMinimum == nil,
              explicitMaximum == nil,
              liveAXString(scrollbar, attribute: kAXRoleAttribute as String) == kAXScrollBarRole as String
    {
        bounds = (0, 1)
    } else {
        bounds = nil
    }

    guard let bounds,
          bounds.minimum.isFinite,
          bounds.maximum.isFinite,
          bounds.minimum < bounds.maximum,
          value >= bounds.minimum,
          value <= bounds.maximum
    else {
        return nil
    }
    return ScrollAxisReading(value: value, minimum: bounds.minimum, maximum: bounds.maximum)
}

private func liveAXNumber(_ element: AXUIElement, attribute: String) -> Double? {
    guard let value = liveAXValue(element, attribute: attribute),
          CFGetTypeID(value) == CFNumberGetTypeID(),
          let number = value as? NSNumber,
          number.doubleValue.isFinite
    else {
        return nil
    }
    return number.doubleValue
}

private func liveAXString(_ element: AXUIElement, attribute: String) -> String? {
    guard let value = liveAXValue(element, attribute: attribute),
          CFGetTypeID(value) == CFStringGetTypeID()
    else {
        return nil
    }
    return value as? String
}

private func liveAXElement(_ element: AXUIElement, attribute: String) -> AXUIElement? {
    guard let value = liveAXValue(element, attribute: attribute),
          CFGetTypeID(value) == AXUIElementGetTypeID()
    else {
        return nil
    }
    return (value as! AXUIElement)
}

private func liveAXValue(_ element: AXUIElement, attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    let result = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    return result == .success ? value : nil
}

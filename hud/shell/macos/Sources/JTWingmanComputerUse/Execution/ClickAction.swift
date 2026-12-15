import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

enum ClickAddressKind: Equatable, Sendable {
    case element
    case coordinates
}

enum ClickRoutePlan: Equatable, Sendable {
    case accessibilityPrimary
    case accessibilityShowMenu
    case accessibilityCandidateThenRoutedEvents
    case routedEvents
}

func clickRoutePlan(
    address: ClickAddressKind,
    button: MouseButtonKind,
    clickCount: Int
) -> ClickRoutePlan {
    switch (address, button, clickCount) {
    case (.element, .left, 1):
        .accessibilityPrimary
    case (.element, .right, 1):
        .accessibilityShowMenu
    case (.coordinates, .left, 1):
        .accessibilityCandidateThenRoutedEvents
    default:
        .routedEvents
    }
}

func clickActionStructuredContent(
    effect: String,
    route: String,
    verified: Bool = false,
    escalationToPixel: Bool = false
) -> [String: ToolResultStructuredValue] {
    var content: [String: ToolResultStructuredValue] = [
        "effect": .string(effect),
        "route": .string(route),
        "verified": .bool(verified),
        "verification_method": .string(
            verified ? "accessibility_selection_readback" : "none"
        ),
        "delivery": .object(["mode": .string("background")]),
    ]
    if verified {
        content["evidence"] = .array([
            .object(["kind": .string("accessibility_readback")]),
        ])
    }
    if escalationToPixel {
        content["escalation"] = .object([
            "target": .string("pixel"),
            "reason": .string("suspected_noop"),
        ])
    }
    return content
}

struct CollectionSelectionReadbackPolicy: Equatable, Sendable {
    let settle: TimeInterval
    let poll: TimeInterval
    let timeout: TimeInterval
    let stability: TimeInterval

    static let cua = CollectionSelectionReadbackPolicy(
        settle: 0.200,
        poll: 0.025,
        timeout: 0.500,
        stability: 0.250
    )
}

func waitForStableCollectionSelection(
    observe: () -> Bool?,
    policy: CollectionSelectionReadbackPolicy = .cua,
    now: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
    sleep: (TimeInterval) -> Void = { Thread.sleep(forTimeInterval: $0) }
) -> Bool {
    sleep(policy.settle)
    let deadline = now() + policy.timeout

    while true {
        if let after = observe(), after {
            sleep(policy.stability)
            if let stableAfter = observe(), stableAfter == after, stableAfter {
                return true
            }
        }
        if now() >= deadline {
            return false
        }
        sleep(policy.poll)
    }
}

private enum ElementAccessibilityDispatch {
    case ordinary
    case verifiedSelection(role: String, route: String)
    case suspectedNoOp
}

enum CoordinateAXCandidateResolution: Equatable {
    case none
    case unique(nodeIndex: Int)
    case ambiguous
    case incomplete
}

func coordinateAXCandidateResolution(
    nodes: [CoordinateAXNode],
    at point: CGPoint
) -> CoordinateAXCandidateResolution {
    guard point.x.isFinite, point.y.isFinite else {
        return .none
    }

    let candidates = nodes.indices.filter { index in
        guard let frame = nodes[index].localFrame,
              frame.origin.x.isFinite,
              frame.origin.y.isFinite,
              frame.width.isFinite,
              frame.height.isFinite,
              frame.width > 0,
              frame.height > 0
        else {
            return false
        }
        return frame.contains(point)
    }
    guard !candidates.isEmpty else {
        return .none
    }
    guard !candidates.contains(where: { !nodes[$0].childrenFullyRepresented }) else {
        return .incomplete
    }

    let candidateSet = Set(candidates)
    var ancestorsWithMatchingDescendants: Set<Int> = []
    for candidate in candidates {
        var parent = nodes[candidate].parentIndex
        while let index = parent, nodes.indices.contains(index) {
            if candidateSet.contains(index) {
                ancestorsWithMatchingDescendants.insert(index)
            }
            parent = nodes[index].parentIndex
        }
    }

    let leaves = candidates.filter { !ancestorsWithMatchingDescendants.contains($0) }
    var branchTargets: Set<Int> = []
    var nonActionableLeaves: Set<Int> = []

    for leaf in leaves {
        if let target = nearestCoordinatePrimaryActionTarget(
            from: leaf,
            nodes: nodes,
            candidateSet: candidateSet
        ) {
            branchTargets.insert(target)
        } else {
            nonActionableLeaves.insert(leaf)
        }

        if branchTargets.count + nonActionableLeaves.count > 1 {
            return .ambiguous
        }
    }

    guard nonActionableLeaves.isEmpty, let target = branchTargets.first else {
        return .none
    }
    return .unique(nodeIndex: target)
}

private func nearestCoordinatePrimaryActionTarget(
    from leaf: Int,
    nodes: [CoordinateAXNode],
    candidateSet: Set<Int>
) -> Int? {
    var current: Int? = leaf
    while let index = current, nodes.indices.contains(index) {
        let node = nodes[index]
        if candidateSet.contains(index),
           node.enabled != false,
           node.supportsPrimaryAction
        {
            return index
        }
        current = node.parentIndex
    }
    return nil
}

struct RoutedCoordinateTarget: Equatable {
    let point: ResolvedScreenshotPoint
    let windowBounds: CGRect
    let windowID: CGWindowID
}

func frontmostRoutedCoordinateTarget(
    at screenPoint: CGPoint,
    pid: pid_t,
    targetWindowID: CGWindowID,
    targetWindowLayer: Int,
    windows: [SnapshotWindowRecord]
) -> RoutedCoordinateTarget? {
    guard let window = windows
        .filter({ record in
            record.pid == pid
                && record.isOnScreen
                && record.bounds.width > 1
                && record.bounds.height > 1
                && record.bounds.contains(screenPoint)
                && (record.windowID == targetWindowID
                    || record.layer > targetWindowLayer)
        })
        .max(by: { lhs, rhs in
            if lhs.layer != rhs.layer {
                return lhs.layer < rhs.layer
            }
            return lhs.zIndex < rhs.zIndex
        })
    else {
        return nil
    }

    return RoutedCoordinateTarget(
        point: ResolvedScreenshotPoint(
            windowLocalPoint: CGPoint(
                x: screenPoint.x - window.bounds.minX,
                y: screenPoint.y - window.bounds.minY
            ),
            screenPoint: screenPoint
        ),
        windowBounds: window.bounds,
        windowID: window.windowID
    )
}

enum ClickAction {
    static func validateRequest(
        elementIndex: String?,
        x: Double?,
        y: Double?,
        clickCount: Int,
        mouseButton: String
    ) throws -> MouseButtonKind {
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
            throw ComputerUseError.invalidArguments("Provide element_token, or snapshot_id together with element_index, or (x, y) to address the click target.")
        }
        guard clickCount >= 1 else {
            throw ComputerUseError.invalidArguments("click_count must be at least 1.")
        }

        let normalizedButton = mouseButton
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        guard let button = MouseButtonKind(rawValue: normalizedButton) else {
            throw ComputerUseError.invalidArguments(
                "mouse_button must be one of: left, right, middle."
            )
        }
        return button
    }

    static func perform(
        service: ComputerUseService,
        cached: CachedSnapshot,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        clickCount: Int,
        button: MouseButtonKind,
        observePostAction: Bool
    ) throws -> ComputerUseActionOutcome {
        if let elementIndex {
            return try performElementClick(
                service: service,
                cached: cached,
                elementIndex: elementIndex,
                button: button,
                clickCount: clickCount,
                observePostAction: observePostAction
            )
        }

        guard let x, let y else {
            throw ComputerUseError.invalidArguments(
                "Provide element_token, or snapshot_id together with element_index, or (x, y) to address the click target."
            )
        }
        return try performCoordinateClick(
            snapshot: cached.snapshot,
            point: CGPoint(x: x, y: y),
            button: button,
            clickCount: clickCount,
            observePostAction: observePostAction
        )
    }

    private static func performElementClick(
        service: ComputerUseService,
        cached: CachedSnapshot,
        elementIndex: String,
        button: MouseButtonKind,
        clickCount: Int,
        observePostAction: Bool
    ) throws -> ComputerUseActionOutcome {
        let record = try service.resolveElementHandle(elementIndex, in: cached)
        let route = clickRoutePlan(address: .element, button: button, clickCount: clickCount)
        let cursorTarget = elementCursorTarget(record: record, snapshot: cached.snapshot)
        moveCursor(to: cursorTarget)

        switch route {
        case .accessibilityPrimary, .accessibilityShowMenu:
            guard let element = record.element else {
                settleCursor(at: cursorTarget)
                throw ComputerUseError.stateUnavailable(
                    "The resolved element has no backing accessibility object. Run `get_app_state` again."
                )
            }
            let requestedAction: String
            switch route {
            case .accessibilityPrimary:
                requestedAction = kAXPressAction as String
            case .accessibilityShowMenu:
                requestedAction = kAXShowMenuAction as String
            default:
                preconditionFailure("Unexpected element accessibility route.")
            }

            let routedSelectionPoint: ResolvedScreenshotPoint?
            if route == .accessibilityPrimary {
                routedSelectionPoint = try? routedElementPoint(
                    record: record,
                    snapshot: cached.snapshot
                )
            } else {
                routedSelectionPoint = nil
            }

            let priorFrontmost = NSWorkspace.shared.frontmostApplication
            let actionResult = Result {
                try performWithOptionalPostActionWindowObservation(
                    enabled: observePostAction,
                    targetPid: cached.snapshot.app.pid,
                    priorFrontmost: priorFrontmost,
                    origin: "click.accessibility"
                ) { () throws -> ElementAccessibilityDispatch in
                    switch route {
                    case .accessibilityPrimary:
                        let routedSelection: ((CollectionSelectionReadback) throws -> Void)?
                        if let point = routedSelectionPoint {
                            routedSelection = { selection in
                                try performVerifiedRoutedSelection(
                                    selection,
                                    snapshot: cached.snapshot,
                                    point: point
                                )
                            }
                        } else {
                            routedSelection = nil
                        }

                        switch try AccessibilityActions.performPrimaryAction(
                            on: element,
                            routedSelection: routedSelection
                        ) {
                        case .performed:
                            return .ordinary
                        case .verifiedSelection(let role, let routed):
                            return .verifiedSelection(
                                role: role,
                                route: routed ? "synthetic_events" : "accessibility"
                            )
                        case .advertisedPressFailed:
                            throw ComputerUseError.stateUnavailable(
                                "The advertised accessibility action could not be dispatched."
                            )
                        case .unavailable:
                            try AccessibilityActions.performActionRegardlessOfAdvertisement(
                                requestedAction,
                                on: element
                            )
                            return .suspectedNoOp
                        }
                    case .accessibilityShowMenu:
                        if try AccessibilityActions.performShowMenu(on: element) {
                            return .ordinary
                        }
                        let advertised = copyActions(element) ?? []
                        guard !advertised.contains(where: {
                            $0.caseInsensitiveCompare(requestedAction) == .orderedSame
                        }) else {
                            throw ComputerUseError.stateUnavailable(
                                "The advertised accessibility action could not be dispatched."
                            )
                        }
                        try AccessibilityActions.performActionRegardlessOfAdvertisement(
                            requestedAction,
                            on: element
                        )
                        return .suspectedNoOp
                    default:
                        preconditionFailure("Unexpected element accessibility route.")
                    }
                }
            }

            do {
                let (dispatch, resultSuffix) = try actionResult.get()
                switch dispatch {
                case .suspectedNoOp:
                    settleCursor(at: cursorTarget)
                    return suspectedNoOpOutcome(resultSuffix: resultSuffix)
                case .verifiedSelection(let role, let route):
                    pulseCursor(at: cursorTarget)
                    return verifiedSelectionOutcome(
                        role: role,
                        route: route,
                        resultSuffix: resultSuffix
                    )
                case .ordinary:
                    pulseCursor(at: cursorTarget)
                    return dispatchedOutcome(route: "accessibility", resultSuffix: resultSuffix)
                }
            } catch {
                settleCursor(at: cursorTarget)
                throw error
            }

        case .routedEvents:
            let point = try routedElementPoint(record: record, snapshot: cached.snapshot)
            return try performRoutedClick(
                snapshot: cached.snapshot,
                point: point,
                button: button,
                clickCount: clickCount,
                cursorTarget: cursorTarget,
                observePostAction: observePostAction
            )

        case .accessibilityCandidateThenRoutedEvents:
            preconditionFailure("Element clicks never use coordinate candidate resolution.")
        }
    }

    private static func performCoordinateClick(
        snapshot: AppSnapshot,
        point: CGPoint,
        button: MouseButtonKind,
        clickCount: Int,
        observePostAction: Bool
    ) throws -> ComputerUseActionOutcome {
        guard let screenshotPixelSize = snapshot.screenshotPixelSize
            ?? snapshot.screenshotPNGData.flatMap(pngPixelSize)
        else {
            throw ComputerUseError.stateUnavailable(
                "Snapshot has no screenshot dimensions for coordinate click; run `get_app_state` again."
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
            actionDescription: "Coordinate click",
            coordinateDescription: "Click",
            inputWindowBounds: liveFrame.liveBounds
        )

        let cursorTarget = makeVisualCursorTarget(
            at: resolved.screenPoint,
            targetWindowID: windowID,
            targetWindowLayer: snapshot.targetWindowLayer,
            screenMappings: currentVisualCursorScreenMappings()
        )
        moveCursor(to: cursorTarget)

        let routedTarget = frontmostRoutedCoordinateTarget(
            at: resolved.screenPoint,
            pid: snapshot.app.pid,
            targetWindowID: windowID,
            targetWindowLayer: snapshot.targetWindowLayer ?? 0,
            windows: SnapshotWindowRecord.allWindows()
        ) ?? RoutedCoordinateTarget(
            point: resolved,
            windowBounds: liveFrame.liveBounds,
            windowID: windowID
        )

        var priorRouteAttempts: [ToolResultStructuredValue] = []
        let routePlan = clickRoutePlan(
            address: .coordinates,
            button: button,
            clickCount: clickCount
        )
        let candidateResolution: CoordinateAXCandidateResolution
        if routePlan != .accessibilityCandidateThenRoutedEvents {
            candidateResolution = .none
        } else if routedTarget.windowID != windowID {
            candidateResolution = .none
            priorRouteAttempts.append(accessibilityFallbackAttempt(
                targetResolution: "not_resolved",
                reason: "frontmost_window_changed"
            ))
        } else if !snapshot.elementFramesMatchScreenshot {
            candidateResolution = .none
            priorRouteAttempts.append(accessibilityFallbackAttempt(
                targetResolution: "not_resolved",
                reason: "candidate_geometry_unavailable"
            ))
        } else if snapshot.accessibilityTreeTruncationReason != nil {
            candidateResolution = .none
            priorRouteAttempts.append(accessibilityFallbackAttempt(
                targetResolution: "not_resolved",
                reason: "candidate_tree_incomplete"
            ))
        } else {
            candidateResolution = coordinateAXCandidateResolution(
                nodes: snapshot.coordinateNodes,
                at: resolved.windowLocalPoint
            )
        }

        if routePlan == .accessibilityCandidateThenRoutedEvents,
           case .unique(let nodeIndex) = candidateResolution,
           snapshot.coordinateNodes.indices.contains(nodeIndex),
           let element = snapshot.coordinateNodes[nodeIndex].element,
           let currentFrame = resolveLocalFrame(
               of: element,
               windowBounds: liveFrame.liveBounds
           ),
           currentFrame.contains(resolved.windowLocalPoint)
        {
            let priorFrontmost = NSWorkspace.shared.frontmostApplication
            let (actionResult, resultSuffix) = try performWithOptionalPostActionWindowObservation(
                enabled: observePostAction,
                targetPid: snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "click.coordinate.accessibility"
            ) {
                try AccessibilityActions.performPrimaryAction(on: element)
            }
            if actionResult.performedAction {
                pulseCursor(at: cursorTarget)
                switch actionResult {
                case .verifiedSelection(let role, _):
                    return verifiedSelectionOutcome(
                        role: role,
                        route: "accessibility",
                        resultSuffix: resultSuffix
                    )
                case .performed, .unavailable, .advertisedPressFailed:
                    return dispatchedOutcome(route: "accessibility", resultSuffix: resultSuffix)
                }
            }
            let fallbackReason = switch actionResult {
            case .advertisedPressFailed: "advertised_press_failed"
            case .unavailable: "primary_action_unavailable"
            case .performed, .verifiedSelection: "unverified_action"
            }
            priorRouteAttempts.append(.object([
                "route": .string("accessibility"),
                "target_resolution": .string("resolved"),
                "dispatch_outcome": .string("not_dispatched"),
                "fallback_reason": .string(fallbackReason),
                "observed_effect": .string("unknown"),
                "verified": .bool(false),
                "verification_method": .string("none"),
            ]))
        } else if routePlan == .accessibilityCandidateThenRoutedEvents,
                  priorRouteAttempts.isEmpty
        {
            let reason = switch candidateResolution {
            case .ambiguous: "ambiguous_ax_candidates"
            case .incomplete: "candidate_subtree_incomplete"
            case .none: "candidate_unavailable"
            case .unique: "candidate_stale"
            }
            let targetResolution = switch candidateResolution {
            case .ambiguous: "ambiguous"
            case .incomplete: "incomplete"
            case .none, .unique: "not_resolved"
            }
            priorRouteAttempts.append(accessibilityFallbackAttempt(
                targetResolution: targetResolution,
                reason: reason
            ))
        }

        return try performRoutedClick(
            snapshot: snapshot,
            point: routedTarget.point,
            windowBounds: routedTarget.windowBounds,
            windowID: routedTarget.windowID,
            button: button,
            clickCount: clickCount,
            cursorTarget: cursorTarget,
            observePostAction: observePostAction,
            priorRouteAttempts: priorRouteAttempts
        )
    }

    private static func performRoutedClick(
        snapshot: AppSnapshot,
        point: ResolvedScreenshotPoint,
        windowBounds liveWindowBounds: CGRect? = nil,
        windowID liveWindowID: CGWindowID? = nil,
        button: MouseButtonKind,
        clickCount: Int,
        cursorTarget: VisualCursorTarget?,
        observePostAction: Bool,
        priorRouteAttempts: [ToolResultStructuredValue] = []
    ) throws -> ComputerUseActionOutcome {
        guard let windowBounds = liveWindowBounds ?? snapshot.windowBounds,
              let windowID = liveWindowID ?? snapshot.targetWindowID
        else {
            settleCursor(at: cursorTarget)
            throw ComputerUseError.stateUnavailable(
                "Background routed click requires a current on-screen target window. Run `get_app_state` again."
            )
        }

        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        let actionResult = Result {
            try performWithOptionalPostActionWindowObservation(
                enabled: observePostAction,
                targetPid: snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "click.synthetic_events"
            ) {
                try InputSimulation.clickRouted(
                    at: point.screenPoint,
                    windowLocalPoint: point.windowLocalPoint,
                    windowBounds: windowBounds,
                    windowID: windowID,
                    pid: snapshot.app.pid,
                    button: button,
                    clickCount: clickCount
                )
            }
        }

        do {
            let (_, resultSuffix) = try actionResult.get()
            pulseCursor(at: cursorTarget)
            return dispatchedOutcome(
                route: "synthetic_events",
                resultSuffix: resultSuffix,
                priorRouteAttempts: priorRouteAttempts
            )
        } catch {
            settleCursor(at: cursorTarget)
            throw error
        }
    }

    private static func performVerifiedRoutedSelection(
        _ selection: CollectionSelectionReadback,
        snapshot: AppSnapshot,
        point: ResolvedScreenshotPoint
    ) throws {
        guard selection.observe() != nil else {
            throw ComputerUseError.stateUnavailable(
                "Selection target stopped exposing AXSelected before delivery. Run `get_app_state` again."
            )
        }
        guard let windowBounds = snapshot.windowBounds,
              let windowID = snapshot.targetWindowID
        else {
            throw ComputerUseError.stateUnavailable(
                "Background routed selection requires a current on-screen target window. Run `get_app_state` again."
            )
        }

        try InputSimulation.clickRouted(
            at: point.screenPoint,
            windowLocalPoint: point.windowLocalPoint,
            windowBounds: windowBounds,
            windowID: windowID,
            pid: snapshot.app.pid,
            button: .left,
            clickCount: 1
        )
        guard waitForStableCollectionSelection(observe: selection.observe) else {
            throw ComputerUseError.stateUnavailable(
                "Coordinate click did not produce a stable AXSelected transition. Run `get_app_state` again before retrying."
            )
        }
    }

    private static func routedElementPoint(
        record: ElementRecord,
        snapshot: AppSnapshot
    ) throws -> ResolvedScreenshotPoint {
        guard let element = record.element,
              let windowBounds = snapshot.windowBounds,
              let currentFrame = resolveLocalFrame(of: element, windowBounds: windowBounds),
              currentFrame.origin.x.isFinite,
              currentFrame.origin.y.isFinite,
              currentFrame.width.isFinite,
              currentFrame.height.isFinite,
              currentFrame.width > 0,
              currentFrame.height > 0
        else {
            throw ComputerUseError.stateUnavailable(
                "The element has no finite visible frame for background routed input. Run `get_app_state` again and use screenshot coordinates."
            )
        }

        let localBounds = CGRect(origin: .zero, size: windowBounds.size)
        let visibleFrame = currentFrame.intersection(localBounds)
        guard !visibleFrame.isNull,
              !visibleFrame.isEmpty,
              visibleFrame.width.isFinite,
              visibleFrame.height.isFinite
        else {
            throw ComputerUseError.stateUnavailable(
                "The element has no finite visible frame for background routed input. Run `get_app_state` again and use screenshot coordinates."
            )
        }

        let localPoint = CGPoint(x: visibleFrame.midX, y: visibleFrame.midY)
        return ResolvedScreenshotPoint(
            windowLocalPoint: localPoint,
            screenPoint: windowPointToGlobalPoint(localPoint, windowBounds: windowBounds)
        )
    }

    private static func elementCursorTarget(
        record: ElementRecord,
        snapshot: AppSnapshot
    ) -> VisualCursorTarget? {
        let currentFrame = record.element.flatMap {
            resolveLocalFrame(of: $0, windowBounds: snapshot.windowBounds)
        }
        return makeVisualCursorTarget(
            localFrame: currentFrame,
            windowBounds: snapshot.windowBounds,
            targetWindowID: snapshot.targetWindowID,
            targetWindowLayer: snapshot.targetWindowLayer,
            screenMappings: currentVisualCursorScreenMappings()
        )
    }

    private static func accessibilityFallbackAttempt(
        targetResolution: String,
        reason: String
    ) -> ToolResultStructuredValue {
        .object([
            "route": .string("accessibility"),
            "target_resolution": .string(targetResolution),
            "dispatch_outcome": .string("not_dispatched"),
            "fallback_reason": .string(reason),
            "observed_effect": .string("unknown"),
            "verified": .bool(false),
            "verification_method": .string("none"),
        ])
    }

    private static func dispatchedOutcome(
        route: String,
        resultSuffix: String = "",
        priorRouteAttempts: [ToolResultStructuredValue] = []
    ) -> ComputerUseActionOutcome {
        var structured = clickActionStructuredContent(
            effect: "unverifiable",
            route: route
        )
        if !priorRouteAttempts.isEmpty {
            structured["route_attempts"] = .array(priorRouteAttempts + [
                .object([
                    "route": .string(route),
                    "target_resolution": .string("resolved"),
                    "dispatch_outcome": .string("dispatched"),
                    "observed_effect": .string("unverifiable"),
                    "verified": .bool(false),
                    "verification_method": .string("none"),
                    "fallback_reason": .null,
                ]),
            ])
        }
        return ComputerUseActionOutcome(
            detail: "Click dispatched in the background.",
            resultSuffix: resultSuffix,
            structuredContent: structured
        )
    }

    private static func suspectedNoOpOutcome(
        resultSuffix: String = ""
    ) -> ComputerUseActionOutcome {
        ComputerUseActionOutcome(
            detail: "The accessibility action was dispatched, but the element does not advertise it. Refresh state and retry with screenshot coordinates if no effect is visible.",
            resultSuffix: resultSuffix,
            structuredContent: clickActionStructuredContent(
                effect: "suspected_noop",
                route: "accessibility",
                escalationToPixel: true
            )
        )
    }

    private static func verifiedSelectionOutcome(
        role: String,
        route: String,
        resultSuffix: String
    ) -> ComputerUseActionOutcome {
        ComputerUseActionOutcome(
            detail: "Selected nearest \(role); confirmed AXSelected=true.",
            resultSuffix: resultSuffix,
            structuredContent: clickActionStructuredContent(
                effect: "confirmed",
                route: route,
                verified: true
            )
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

    private static func pulseCursor(at target: VisualCursorTarget?) {
        guard let target else { return }
        VisualCursorSupport.performOnMain {
            SoftwareCursorOverlay.pulseAction(at: target.point, in: target.window)
        }
    }
}

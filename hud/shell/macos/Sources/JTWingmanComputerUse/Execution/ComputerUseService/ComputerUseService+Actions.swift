import AppKit
import ApplicationServices

func typeTextUnverifiableEscalation(
    surface: TypeTextSurface,
    usedPixelFocus: Bool,
    deliveryMode: TextDeliveryMode
) -> ToolResultStructuredValue? {
    if surface == .web {
        if usedPixelFocus {
            return .object([
                "recommended": .string("verify_state"),
                "reason": .string(
                    deliveryMode == .background
                        ? "The snapshot-bound pixel-focus rung already ran, and web accessibility readback is not independent renderer evidence. Inspect the refreshed screenshot; if the text is absent, retry once with delivery_mode set to foreground."
                        : "The snapshot-bound pixel-focus and foreground rungs already ran, and web accessibility readback is not independent renderer evidence. Inspect the refreshed screenshot before deciding whether any text remains."
                ),
            ])
        }
        return .object([
            "recommended": .string("px"),
            "reason": .string(
                "Web accessibility readback is not independent renderer evidence. Inspect the refreshed screenshot; if the text is absent, re-run type_text with snapshot-bound x and y coordinates so pixel focus and typing occur atomically."
            ),
        ])
    }
    guard deliveryMode == .background else {
        return nil
    }
    return .object([
        "recommended": .string(TextDeliveryMode.foreground.rawValue),
        "reason": .string(
            "Background delivery could not be confirmed. Inspect the refreshed state; use foreground only if the text is absent."
        ),
    ])
}

func exactWindowValueEditingTargetMatches(
    _ window: ComputerUseWindowDescriptor?,
    processIdentifier: pid_t,
    windowID: CGWindowID,
    focusedWindowID: CGWindowID?
) -> Bool {
    guard windowID != 0, let window else { return false }
    return window.windowID == windowID
        && window.ownerProcessIdentifier == processIdentifier
        && window.isOnScreen
        && focusedWindowID == windowID
}

extension ComputerUseService {
    public func click(
        app query: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        clickCount: Int,
        mouseButton: String
    ) throws -> ToolCallResult {
        let normalizedElementIndex = elementIndex?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        let button = try ClickAction.validateRequest(
            elementIndex: normalizedElementIndex,
            x: x,
            y: y,
            clickCount: clickCount,
            mouseButton: mouseButton
        )

        return try performCachedActionAndRefreshWithOutcome(
            for: query,
            closedStructuredContent: true,
            observePostAction: postActionObservationEnabled
        ) { cached in
            let cached = try actionSnapshot(cached, elementIndex: normalizedElementIndex, x: x, y: y)
            return try ClickAction.perform(
                service: self,
                cached: cached,
                elementIndex: normalizedElementIndex,
                x: x,
                y: y,
                clickCount: clickCount,
                button: button,
                observePostAction: postActionObservationEnabled
            )
        }
    }

    public func performSecondaryAction(app query: String, elementIndex: String, action: String) throws -> ToolCallResult {
        try performCachedActionAndRefresh(
            for: query,
            route: "accessibility"
        ) { cached in
            let cached = try actionSnapshot(cached, elementIndex: elementIndex)
            let record = try resolveElementHandle(elementIndex, in: cached)

            guard let rawAction = record.rawAction(matching: action) else {
                throw ComputerUseError.invalidArguments(
                    "\(action) is not a valid secondary action for \(record.index)"
                )
            }

            guard let element = record.element else {
                throw ComputerUseError.stateUnavailable("element \(elementIndex) has no backing accessibility object")
            }

            let cursorTarget = makeVisualCursorTarget(
                localFrame: record.localFrame,
                windowBounds: cached.snapshot.windowBounds,
                targetWindowID: cached.snapshot.targetWindowID,
                targetWindowLayer: cached.snapshot.targetWindowLayer,
                screenMappings: currentVisualCursorScreenMappings()
            )
            moveActionCursor(to: cursorTarget)

            let priorFrontmost = SkyLightEventPoster
                .actualFrontmostProcessIdentifier()
                .flatMap { NSRunningApplication(processIdentifier: $0) }
                ?? NSWorkspace.shared.frontmostApplication
            let (_, resultSuffix) = try performWithOptionalPostActionWindowObservation(
                enabled: postActionObservationEnabled,
                targetPid: cached.snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "perform_secondary_action.AXAction"
            ) {
                try AccessibilityActions.ensureActionEnabled(rawAction, on: element)
                let result = AXUIElementPerformAction(element, rawAction as CFString)
                guard result == .success else {
                    throw ComputerUseError.stateUnavailable("AXUIElementPerformAction failed with \(result.rawValue)")
                }
            }

            pulseActionCursor(at: cursorTarget)
            return resultSuffix
        }
    }

    public func scroll(
        app query: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        deltaX: Int32,
        deltaY: Int32
    ) throws -> ToolCallResult {
        let normalizedElementIndex = elementIndex?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        try ScrollAction.validateRequest(
            elementIndex: normalizedElementIndex,
            x: x,
            y: y,
            deltaX: deltaX,
            deltaY: deltaY
        )

        return try performCachedActionAndRefreshWithOutcome(
            for: query,
            closedStructuredContent: true,
            observePostAction: postActionObservationEnabled
        ) { cached in
            let cached = try actionSnapshot(cached, elementIndex: normalizedElementIndex, x: x, y: y)
            let target: ScrollResolvedTarget
            if let normalizedElementIndex {
                target = .element(
                    record: try resolveElementHandle(normalizedElementIndex, in: cached),
                    handle: normalizedElementIndex
                )
            } else if let x, let y {
                target = .coordinates(CGPoint(x: x, y: y))
            } else {
                preconditionFailure("Validated scroll request has no target.")
            }
            return try scrollAction(
                target,
                deltaX,
                deltaY,
                cached.snapshot,
                postActionObservationEnabled
            )
        }
    }

    public func drag(app query: String, fromX: Double, fromY: Double, toX: Double, toY: Double) throws -> ToolCallResult {
        try performCachedActionAndRefresh(
            for: query,
            route: "synthetic_events"
        ) { cached in
            let cached = try actionSnapshot(cached, x: fromX, y: fromY)
            return try performDragAction(
                snapshot: cached.snapshot,
                fromX: fromX,
                fromY: fromY,
                toX: toX,
                toY: toY,
                postActionObservationEnabled: postActionObservationEnabled
            )
        }
    }

    public func typeText(
        app query: String?,
        text: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        scope: TypeTextScope,
        deliveryMode: TextDeliveryMode,
        delayMilliseconds: Int
    ) throws -> ToolCallResult {
        guard scope == .exactWindow else {
            return try typeTextBestEffort(
                app: query,
                text: text,
                scope: scope,
                delayMilliseconds: delayMilliseconds
            )
        }
        guard let query else {
            throw ComputerUseError.missingArgument("app")
        }
        let initial = try currentCachedSnapshot(for: query)
        let initialWindowFacts = initial.snapshot.targetWindowID.map {
            ExactWindowAXTarget.typeTextWindowFacts(
                processIdentifier: initial.snapshot.app.pid,
                windowID: $0
            )
        }
        let observePostAction = initialWindowFacts?.targetIsReady == true
        try RoutedWindowInputDispatchGate.acquireCancellable(
            processIdentifier: initial.snapshot.app.pid
        )
        defer {
            RoutedWindowInputDispatchGate.release(
                processIdentifier: initial.snapshot.app.pid
            )
        }

        return try performCachedActionAndRefreshWithOutcome(
            for: query,
            observePostAction: observePostAction,
            refreshOnError: true
        ) { cached in
            guard cached.token == initial.token,
                  cached.snapshot.app.pid == initial.snapshot.app.pid,
                  cached.snapshot.targetWindowID
                    == initial.snapshot.targetWindowID
            else {
                throw ComputerUseError.stateUnavailable(
                    "The cached type_text snapshot or target changed while waiting for its transaction lease. Run `get_app_state` again."
                )
            }

            let cached = try actionSnapshot(
                cached, elementIndex: elementIndex, x: x, y: y, useFocusedElement: true
            )
            let target: TypeTextTarget
            if let elementIndex {
                let record = try resolveElementHandle(
                    elementIndex,
                    in: cached
                )
                guard let element = record.element else {
                    throw ComputerUseError.stateUnavailable(
                        "The resolved type_text element has no live accessibility object. Run `get_app_state` again."
                    )
                }
                target = .element(element, handle: elementIndex)
            } else if let x, let y {
                target = .coordinates(CGPoint(x: x, y: y))
            } else {
                target = .implicitFocused
            }
            let priorFrontmost = NSWorkspace.shared.frontmostApplication
            let (outcome, resultSuffix) = try performWithOptionalPostActionWindowObservation(
                enabled: true,
                targetPid: cached.snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "type_text.\(deliveryMode.rawValue)",
                suppressFocusChanges: deliveryMode == .background
            ) {
                try ValueEditing.typeTextOutcome(
                    text,
                    in: cached.snapshot,
                    deliveryMode: deliveryMode,
                    target: target,
                    delayMilliseconds: delayMilliseconds,
                    gateAlreadyHeld: true
                )
            }

            let foregroundAttempt = outcome.routeAttempts.last {
                $0.route == "foreground_session"
            }
            let activationStatus: String
            if deliveryMode == .background {
                activationStatus = "not_requested"
            } else {
                switch foregroundAttempt?.dispatchOutcome {
                case "activated":
                    activationStatus = "confirmed"
                case "not_required":
                    activationStatus = "not_required"
                case let status? where status.hasPrefix(
                    "activation_indeterminate"
                ):
                    activationStatus = "indeterminate"
                case .some:
                    activationStatus = "refused"
                case nil:
                    activationStatus = "not_started"
                }
            }

            var structuredContent: [String: ToolResultStructuredValue] = [
                "path": .string(outcome.path),
                "characters": .integer(Int64(outcome.requestedCharacters)),
                "requested_chars": .integer(Int64(outcome.requestedCharacters)),
                "verified": .bool(outcome.verified),
                "effect": .string(outcome.effect.rawValue),
                "dispatched": .bool(outcome.dispatched),
                "retryable": .bool(outcome.retryable),
                "verification_method": .string(
                    outcome.verificationMethod
                ),
                "surface": .string(outcome.surface.rawValue),
                "scope": .string(scope.rawValue),
                "delivery": .object([
                    "mode": .string(deliveryMode.rawValue),
                    "scope": .string(scope.rawValue),
                ]),
                "target": .object([
                    "kind": .string(target.description),
                    "window_id": cached.snapshot.targetWindowID.map {
                        .integer(Int64($0))
                    } ?? .null,
                ]),
                "foreground": .object([
                    "activated": .bool(outcome.foregroundActivated),
                    "activation_status": .string(activationStatus),
                    "restoration": .string(
                        outcome.restorationStatus.rawValue
                    ),
                    "restoration_failed": .bool(
                        outcome.restorationStatus == .failed
                    ),
                ]),
                "route_attempts": .array(
                    outcome.routeAttempts.map(\.structuredValue)
                ),
            ]
            if let deliveredCharacters = outcome.deliveredCharacters {
                structuredContent["delivered_chars"] = .integer(Int64(deliveredCharacters))
            }
            if outcome.effect == .partial,
               outcome.retryable,
               let deliveredCharacters = outcome.deliveredCharacters
            {
                structuredContent["code"] = .string(
                    "type_text_incomplete"
                )
                structuredContent["retry_from_character"] = .integer(
                    Int64(deliveredCharacters)
                )
            } else if outcome.restorationStatus == .failed {
                structuredContent["code"] = .string(
                    "type_text_restoration_failed"
                )
            } else if outcome.effect == .indeterminate {
                structuredContent["code"] = .string(
                    "type_text_indeterminate"
                )
                structuredContent["escalation"] = .object([
                    "recommended": .string("verify_state"),
                    "reason": .string(
                        "A non-idempotent actuator may have mutated the target. Inspect the refreshed state before any retry."
                    ),
                ])
            } else if outcome.effect == .refused
                || outcome.effect == .failed
            {
                structuredContent["code"] = .string(
                    outcome.effect == .refused
                        ? "type_text_refused"
                        : "type_text_failed"
                )
                if deliveryMode == .background,
                   outcome.routeAttempts.contains(where: {
                       $0.route == "keyboard_route_policy"
                   })
                {
                    structuredContent["escalation"] = .object([
                        "recommended": .string(
                            TextDeliveryMode.foreground.rawValue
                        ),
                        "reason": .string(
                            "No text was dispatched because safe background keyboard routing could not be established."
                        ),
                    ])
                }
            } else if outcome.effect == .unverifiable,
                      let escalation = typeTextUnverifiableEscalation(
                          surface: outcome.surface,
                          usedPixelFocus: outcome.routeAttempts.contains {
                              $0.route == "pixel_focus"
                                  && $0.dispatchOutcome == "dispatched"
                          },
                          deliveryMode: deliveryMode
                      )
            {
                structuredContent["escalation"] = escalation
            }
            let mark: String
            switch outcome.effect {
            case .confirmed:
                mark = "✅ Inserted"
            case .partial:
                mark = "⚠️ Partially inserted"
            case .unverifiable:
                mark = "📨 Dispatched (unverified)"
            case .indeterminate:
                mark = "⚠️ Indeterminate"
            case .refused:
                mark = "⛔️ Refused"
            case .failed:
                mark = "❌ Failed"
            }
            return ComputerUseActionOutcome(
                detail: "\(mark): \(outcome.detail).",
                resultSuffix: resultSuffix,
                structuredContent: structuredContent,
                isError: outcome.isError
            )
        }
    }

    private func typeTextBestEffort(
        app query: String?,
        text: String,
        scope: TypeTextScope,
        delayMilliseconds: Int
    ) throws -> ToolCallResult {
        precondition(scope != .exactWindow)
        let sanitized = TextPayloadSanitizer
            .stripTrailingAgentProtocolTags(text)
        guard !sanitized.isEmpty else {
            return ToolCallResult(
                content: [.text("No text was requested; no mutation was dispatched.")],
                structuredContent: [
                    "path": .string("noop"),
                    "scope": .string(scope.rawValue),
                    "effect": .string(TypeTextEffect.confirmed.rawValue),
                    "verified": .bool(true),
                    "dispatched": .bool(false),
                    "requested_chars": .integer(0),
                    "synthesized_chars": .integer(0),
                    "retryable": .bool(false),
                    "verification_method": .string("empty_request"),
                ]
            )
        }

        let targetApplication: NSRunningApplication
        let path: String
        switch scope {
        case .exactWindow:
            preconditionFailure("Exact-window type_text has a separate path.")
        case .processFocused:
            guard let query else {
                throw ComputerUseError.missingArgument("app")
            }
            targetApplication = try AppDiscovery.resolveRunningApp(query)
                .runningApplication
            path = "pid_key_events_best_effort"
        case .desktopFrontmost:
            guard let pid = SkyLightEventPoster
                .actualFrontmostProcessIdentifier(),
                  let application = NSRunningApplication(
                      processIdentifier: pid
                  ),
                  !application.isTerminated
            else {
                throw ComputerUseError.stateUnavailable(
                    "desktop_frontmost type_text could not identify a live frontmost application."
                )
            }
            targetApplication = application
            path = "desktop_hid_best_effort"
        }
        if AppSafetyPolicy.isBlocked(
            bundleIdentifier: targetApplication.bundleIdentifier
        ) {
            throw AppSafetyPolicy.permissionDenied(
                bundleIdentifier: targetApplication.bundleIdentifier
                    ?? "unknown"
            )
        }
        if screenSharingTypeTextDeliveryPolicy(
            bundleIdentifier: targetApplication.bundleIdentifier,
            deliveryMode: .background
        ) == .refuseBackground {
            throw ComputerUseError.invalidArguments(
                "Screen Sharing refuses best-effort background typing. Use exact_window with delivery_mode set to foreground."
            )
        }

        let pid = targetApplication.processIdentifier
        try RoutedWindowInputDispatchGate.acquireCancellable(
            processIdentifier: pid
        )
        defer {
            RoutedWindowInputDispatchGate.release(processIdentifier: pid)
        }

        do {
            let report: TextSynthesisReport
            switch scope {
            case .exactWindow:
                preconditionFailure("Exact-window type_text has a separate path.")
            case .processFocused:
                report = try InputSimulation.typeText(
                    sanitized,
                    pid: pid,
                    delayMilliseconds: delayMilliseconds,
                    gateAlreadyHeld: true
                )
            case .desktopFrontmost:
                guard SkyLightEventPoster.actualFrontmostProcessIdentifier()
                    == pid
                else {
                    throw ComputerUseError.stateUnavailable(
                        "The frontmost application changed before desktop_frontmost text dispatch."
                    )
                }
                report = try InputSimulation.typeTextGlobal(
                    sanitized,
                    delayMilliseconds: delayMilliseconds
                )
            }
            return bestEffortTypeTextResult(
                detail: "Dispatched \(report.dispatchedGraphemes) paced grapheme(s) through explicit \(scope.rawValue) scope; no independent readback is available",
                path: path,
                scope: scope,
                requestedCharacters: sanitized.count,
                synthesizedCharacters: report.dispatchedGraphemes,
                effect: .unverifiable,
                dispatched: !sanitized.isEmpty,
                targetPID: pid,
                isError: false
            )
        } catch let error as TextSynthesisDispatchError {
            return bestEffortTypeTextResult(
                detail: error.mutationMayHaveOccurred
                    ? "Best-effort synthesis stopped after dispatch began; inspect state before any retry"
                    : "Best-effort synthesis failed before any event was posted",
                path: path,
                scope: scope,
                requestedCharacters: sanitized.count,
                synthesizedCharacters: error.dispatchedGraphemes,
                effect: error.mutationMayHaveOccurred
                    ? .indeterminate
                    : .failed,
                dispatched: error.mutationMayHaveOccurred,
                targetPID: pid,
                isError: true,
                failureReason: error.underlyingDescription
            )
        }
    }

    private func bestEffortTypeTextResult(
        detail: String,
        path: String,
        scope: TypeTextScope,
        requestedCharacters: Int,
        synthesizedCharacters: Int,
        effect: TypeTextEffect,
        dispatched: Bool,
        targetPID: pid_t,
        isError: Bool,
        failureReason: String? = nil
    ) -> ToolCallResult {
        var structured: [String: ToolResultStructuredValue] = [
            "path": .string(path),
            "scope": .string(scope.rawValue),
            "effect": .string(effect.rawValue),
            "verified": .bool(false),
            "dispatched": .bool(dispatched),
            "requested_chars": .integer(Int64(requestedCharacters)),
            "synthesized_chars": .integer(Int64(synthesizedCharacters)),
            "retryable": .bool(false),
            "verification_method": .string("none"),
            "target": .object([
                "kind": .string(scope.rawValue),
                "pid": .integer(Int64(targetPID)),
                "window_id": .null,
            ]),
            "route_attempts": .array([.object([
                "route": .string(path),
                "target_resolution": .string(scope.rawValue),
                "dispatch_outcome": .string(
                    dispatched ? "dispatched" : "not_dispatched"
                ),
                "observed_effect": .string(effect.rawValue),
                "verified": .bool(false),
                "verification_method": .string("none"),
                "fallback_reason": failureReason.map(
                    ToolResultStructuredValue.string
                ) ?? .null,
            ])]),
        ]
        if effect == .indeterminate {
            structured["code"] = .string("type_text_indeterminate")
            structured["escalation"] = .object([
                "recommended": .string("verify_state"),
                "reason": .string(
                    "A best-effort non-idempotent actuator may have mutated the target. Inspect state before any retry."
                ),
            ])
        }
        return ToolCallResult(
            content: [.text(detail + ".")],
            structuredContent: structured,
            isError: isError
        )
    }

    public func pressKey(app query: String, key: String) throws -> ToolCallResult {
        try performCachedActionAndRefresh(
            for: query,
            route: "targeted_events"
        ) { cached in
            try performKeyPress(
                key,
                targetApp: cached.snapshot.app,
                observePostAction: postActionObservationEnabled
            )
        }
    }

    /// Sends a key to the process pinned by this session's initial observation.
    /// Unlike `pressKey`, this remains available after the cached window closes.
    public func pressKeyOnPinnedProcess(
        app query: String,
        key: String
    ) throws -> ToolCallResult {
        try pressKeyOnPinnedProcess(
            app: query,
            key: key,
            observePostAction: postActionObservationEnabled
        )
    }

    /// Sends a key to the pinned process with explicit post-action observation
    /// control. Focus suppression remains active when observation is disabled.
    public func pressKeyOnPinnedProcess(
        app query: String,
        key: String,
        observePostAction: Bool
    ) throws -> ToolCallResult {
        try performPinnedActionAndRefresh(
            for: query,
            observePostAction: observePostAction,
            route: "targeted_events"
        ) { app in
            try performKeyPress(
                key,
                targetApp: app,
                observePostAction: observePostAction
            )
        }
    }

    public func setValue(app query: String, elementIndex: String, value: String) throws -> ToolCallResult {
        try performCachedActionAndRefreshWithOutcome(
            for: query,
            observePostAction: postActionObservationEnabled
        ) { cached in
            let cached = try actionSnapshot(cached, elementIndex: elementIndex)
            let record = try resolveElementHandle(elementIndex, in: cached)
            let screenMappings = currentVisualCursorScreenMappings()
            let cursorTarget = preferredSetValueVisualCursorTarget(
                record: record,
                snapshot: cached.snapshot,
                requestedValue: value,
                screenMappings: screenMappings
            )
            moveActionCursor(to: cursorTarget)

            let priorFrontmost = NSWorkspace.shared.frontmostApplication
            let actionResult = Result {
                try performWithOptionalPostActionWindowObservation(
                    enabled: postActionObservationEnabled,
                    targetPid: cached.snapshot.app.pid,
                    priorFrontmost: priorFrontmost,
                    origin: "set_value.AXValue"
                ) {
                    try ValueEditing.setValueOutcome(
                        record: record,
                        value: value,
                        targetApp: cached.snapshot.app
                    )
                }
            }

            do {
                let (outcome, resultSuffix) = try actionResult.get()
                settleActionCursor(at: cursorTarget)
                let verified = outcome.verified ?? false
                return ComputerUseActionOutcome(
                    detail: outcome.detail,
                    resultSuffix: resultSuffix,
                    structuredContent: [
                        "path": .string("ax"),
                        "verified": .bool(verified),
                        "effect": .string(verified ? "confirmed" : "unverifiable"),
                    ]
                )
            } catch {
                settleActionCursor(at: cursorTarget)
                throw error
            }
        }
    }

    public func setFocusedValue(
        app query: String,
        value: String
    ) throws -> ToolCallResult {
        try setFocusedValue(
            app: query,
            value: value,
            observePostAction: postActionObservationEnabled
        )
    }

    /// Refreshes the focused AX element, writes its value, and optionally
    /// observes again after the verified write.
    public func setFocusedValue(
        app query: String,
        value: String,
        observePostAction: Bool
    ) throws -> ToolCallResult {
        _ = try observedAppStateResult(for: query)
        return try performCachedActionAndRefreshWithOutcome(
            for: query,
            observePostAction: observePostAction
        ) {
            cached in
            let priorFrontmost = NSWorkspace.shared.frontmostApplication
            let (outcome, resultSuffix) = try performWithOptionalPostActionWindowObservation(
                enabled: observePostAction,
                targetPid: cached.snapshot.app.pid,
                priorFrontmost: priorFrontmost,
                origin: "set_focused_value.AXValue"
            ) {
                try ValueEditing.setFocusedValueOutcome(
                    value,
                    in: cached.snapshot
                )
            }
            let verified = outcome.verified ?? false
            return ComputerUseActionOutcome(
                detail: outcome.detail,
                resultSuffix: resultSuffix,
                structuredContent: [
                    "path": .string("ax"),
                    "verified": .bool(verified),
                    "effect": .string(
                        verified ? "confirmed" : "unverifiable"
                    ),
                ]
            )
        }
    }

    /// Checks only the pinned process and WindowServer records. It does not
    /// resolve another application or build an accessibility snapshot.
    public func pinnedProcessHasUsableWindow(
        app query: String
    ) throws -> Bool {
        try pinnedWindowUsability(
            requiredPinnedApplication(for: query)
        )
    }

    /// Returns the process identifier pinned by the initial observation
    /// without resolving, launching, or activating another application.
    public func pinnedProcessIdentifier(
        app query: String
    ) throws -> pid_t {
        try requiredPinnedApplication(for: query).pid
    }

    /// Holds one target-specific focus-suppression lease across a compound
    /// pinned-process operation. Nested pinned actions reuse the lease.
    public func withPinnedProcessFocusSuppressed<T>(
        app query: String,
        settleInterval: TimeInterval,
        operation: () async throws -> T
    ) async throws -> T {
        guard settleInterval.isFinite, settleInterval >= 0 else {
            throw ComputerUseError.invalidArguments(
                "The focus-suppression settle interval must be finite and nonnegative."
            )
        }
        let targetApp = try requiredPinnedApplication(for: query)
        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        return try await ActionFocusGuard.shared.withFocusSuppressed(
            targetPid: targetApp.pid,
            priorFrontmost: priorFrontmost,
            origin: "pinned_process.compound_action",
            settleInterval: settleInterval,
            action: operation
        )
    }

    /// Writes and verifies the currently focused AX value on the pinned
    /// process without building a full accessibility snapshot.
    public func setFocusedValueOnPinnedProcess(
        app query: String,
        value: String
    ) throws -> Bool {
        let targetApp = try requiredPinnedApplication(for: query)
        _ = try TargetedProcessValidation.runningApplication(
            processIdentifier: targetApp.pid,
            expectedApplication: targetApp.runningApplication
        )
        return try setFocusedValueDirectly(value, targetApp: targetApp)
    }

    /// Writes and verifies the currently focused AX value on a specific
    /// running process without resolving, launching, or observing an app.
    public func setFocusedValueOnProcess(
        processIdentifier: pid_t,
        value: String
    ) throws -> Bool {
        let application = try TargetedProcessValidation.runningApplication(
            processIdentifier: processIdentifier
        )
        let targetApp = RunningAppDescriptor(
            name: application.localizedName
                ?? application.bundleIdentifier
                ?? "process \(processIdentifier)",
            bundleIdentifier: application.bundleIdentifier,
            pid: processIdentifier,
            runningApplication: application
        )
        return try setFocusedValueDirectly(value, targetApp: targetApp)
    }

    /// Writes and verifies the focused AX value only while the supplied exact
    /// WindowServer window is the process's focused window.
    public func setFocusedValueOnWindow(
        processIdentifier: pid_t,
        windowID: CGWindowID,
        value: String
    ) throws -> Bool {
        try setFocusedValueOnWindow(
            processIdentifier: processIdentifier,
            windowID: windowID,
            value: value,
            afterFocusedElementAcquired: {}
        )
    }

    func setFocusedValueOnWindow(
        processIdentifier: pid_t,
        windowID: CGWindowID,
        value: String,
        afterFocusedElementAcquired: () throws -> Void
    ) throws -> Bool {
        guard AXIsProcessTrusted() else {
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        }
        let inspector = SystemComputerUseWindowInspector()
        guard exactWindowValueEditingTargetMatches(
            inspector.window(windowID: windowID),
            processIdentifier: processIdentifier,
            windowID: windowID,
            focusedWindowID: inspector.focusedWindow(
                processIdentifier: processIdentifier
            )?.windowID
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The requested window is not an on-screen focused accessibility window owned by the process."
            )
        }
        try ExactWindowAXTarget.validateKeyboardTarget(
            processIdentifier: processIdentifier,
            windowID: windowID
        )
        guard let focusedElement = ExactWindowAXTarget.focusedElement(
            processIdentifier: processIdentifier,
            windowID: windowID
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The focused accessibility element could not be proven to belong to the requested window."
            )
        }
        try afterFocusedElementAcquired()
        let application = try TargetedProcessValidation.runningApplication(
            processIdentifier: processIdentifier
        )
        let targetApp = RunningAppDescriptor(
            name: application.localizedName
                ?? application.bundleIdentifier
                ?? "process \(processIdentifier)",
            bundleIdentifier: application.bundleIdentifier,
            pid: processIdentifier,
            runningApplication: application
        )
        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        let (outcome, _) = try performWithOptionalPostActionWindowObservation(
            enabled: false,
            targetPid: processIdentifier,
            priorFrontmost: priorFrontmost,
            origin: "set_focused_value.exact_window.AXValue"
        ) {
            guard exactWindowValueEditingTargetMatches(
                inspector.window(windowID: windowID),
                processIdentifier: processIdentifier,
                windowID: windowID,
                focusedWindowID: inspector.focusedWindow(
                    processIdentifier: processIdentifier
                )?.windowID
            ),
                  ExactWindowAXTarget.windowID(of: focusedElement)
                    == windowID
            else {
                throw ComputerUseError.stateUnavailable(
                    "The exact window lost focus before value editing."
                )
            }
            return try ValueEditing.setFocusedValueOutcome(
                value,
                exactFocusedElement: focusedElement,
                targetApp: targetApp
            )
        }
        guard exactWindowValueEditingTargetMatches(
            inspector.window(windowID: windowID),
            processIdentifier: processIdentifier,
            windowID: windowID,
            focusedWindowID: inspector.focusedWindow(
                processIdentifier: processIdentifier
            )?.windowID
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The exact window changed, became off-screen, or lost focus during value editing."
            )
        }
        guard ExactWindowAXTarget.windowID(of: focusedElement) == windowID
        else {
            throw ComputerUseError.stateUnavailable(
                "The edited accessibility element no longer belongs to the requested window."
            )
        }
        return outcome.verified == true
    }

    private func setFocusedValueDirectly(
        _ value: String,
        targetApp: RunningAppDescriptor
    ) throws -> Bool {
        guard AXIsProcessTrusted() else {
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        }
        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        let (outcome, _) = try performWithOptionalPostActionWindowObservation(
            enabled: false,
            targetPid: targetApp.pid,
            priorFrontmost: priorFrontmost,
            origin: "set_focused_value.AXValue"
        ) {
            try ValueEditing.setFocusedValueOutcome(
                value,
                targetApp: targetApp
            )
        }
        return outcome.verified == true
    }

    private func performKeyPress(
        _ key: String,
        targetApp: RunningAppDescriptor,
        observePostAction: Bool
    ) throws -> String {
        let priorFrontmost = NSWorkspace.shared.frontmostApplication
        let (_, resultSuffix) = try performWithOptionalPostActionWindowObservation(
            enabled: observePostAction,
            targetPid: targetApp.pid,
            priorFrontmost: priorFrontmost,
            origin: "press_key.CGEvent"
        ) {
            try targetedKeyPressService.pressKey(
                key,
                processIdentifier: targetApp.pid
            )
        }
        return resultSuffix
    }

    public func refreshedFocusedValue(app query: String) throws -> String? {
        let cached = try refreshCachedSnapshot(for: query)
        return ValueEditing.focusedValue(in: cached.snapshot)
    }
}

func performWithOptionalPostActionWindowObservation<T>(
    enabled: Bool,
    targetPid: pid_t,
    priorFrontmost: NSRunningApplication?,
    origin: String,
    suppressFocusChanges: Bool = true,
    action: () throws -> T
) throws -> (result: T, resultSuffix: String) {
    guard enabled else {
        let result = try suppressFocusChanges
            ? ActionFocusGuard.shared.withFocusSuppressed(
                targetPid: targetPid,
                priorFrontmost: priorFrontmost,
                origin: origin,
                action: action
            )
            : action()
        return (result, "")
    }

    let windowSnapshot = ActionWindowChangeDetector.snapshot(
        priorFrontmost: priorFrontmost,
        suppressFocusChanges: suppressFocusChanges
    )
    let actionResult = Result {
        try suppressFocusChanges
            ? ActionFocusGuard.shared.withFocusSuppressed(
                targetPid: targetPid,
                priorFrontmost: priorFrontmost,
                origin: origin,
                action: action
            )
            : action()
    }
    let changes = windowSnapshot.detect()
    return (try actionResult.get(), changes.resultSuffix)
}

func performDragAction(
    snapshot: AppSnapshot,
    fromX: Double,
    fromY: Double,
    toX: Double,
    toY: Double,
    postActionObservationEnabled: Bool = true
) throws -> String {
    let startScreenshotPoint = CGPoint(x: fromX, y: fromY)
    let endScreenshotPoint = CGPoint(x: toX, y: toY)
    try validateDragScreenshotPointIsFinite(startScreenshotPoint)
    try validateDragScreenshotPointIsFinite(endScreenshotPoint)

    let screenshotSize = try dragScreenshotPixelSize(snapshot)
    try validateDragScreenshotPoint(startScreenshotPoint, in: screenshotSize)
    try validateDragScreenshotPoint(endScreenshotPoint, in: screenshotSize)

    let liveFrame = try validateLiveScreenshotWindowFrame(
        snapshot: snapshot,
        screenshotPixelSize: screenshotSize
    )
    guard let windowID = snapshot.targetWindowID else {
        preconditionFailure("Live screenshot frame validation requires a target window.")
    }
    let coordinateBounds = liveFrame.coordinateBounds

    let captureLocalStart = screenshotPixelToWindowPoint(
        startScreenshotPoint,
        screenshotPixelSize: screenshotSize,
        windowBounds: coordinateBounds
    )
    let captureLocalEnd = screenshotPixelToWindowPoint(
        endScreenshotPoint,
        screenshotPixelSize: screenshotSize,
        windowBounds: coordinateBounds
    )
    let globalStart = windowPointToGlobalPoint(captureLocalStart, windowBounds: coordinateBounds)
    let globalEnd = windowPointToGlobalPoint(captureLocalEnd, windowBounds: coordinateBounds)
    let windowLocalStart = CGPoint(
        x: globalStart.x - liveFrame.liveBounds.minX, y: globalStart.y - liveFrame.liveBounds.minY
    )
    let windowLocalEnd = CGPoint(
        x: globalEnd.x - liveFrame.liveBounds.minX, y: globalEnd.y - liveFrame.liveBounds.minY
    )

    let screenMappings = currentVisualCursorScreenMappings()
    let startCursorTarget = makeVisualCursorTarget(
        at: globalStart,
        targetWindowID: windowID,
        targetWindowLayer: snapshot.targetWindowLayer,
        screenMappings: screenMappings
    )
    let endCursorTarget = makeVisualCursorTarget(
        at: globalEnd,
        targetWindowID: windowID,
        targetWindowLayer: snapshot.targetWindowLayer,
        screenMappings: screenMappings
    )
    moveActionCursor(to: startCursorTarget)
    animateActionCursorDrag(from: startCursorTarget, to: endCursorTarget)

    let priorFrontmost = NSWorkspace.shared.frontmostApplication
    let actionResult = Result {
        try performWithOptionalPostActionWindowObservation(
            enabled: postActionObservationEnabled,
            targetPid: snapshot.app.pid,
            priorFrontmost: priorFrontmost,
            origin: "drag.CGEvent"
        ) {
            try dispatchDragTargeted(
                from: globalStart,
                to: globalEnd,
                pid: snapshot.app.pid,
                windowLocalStart: windowLocalStart,
                windowLocalEnd: windowLocalEnd,
                windowBounds: liveFrame.liveBounds,
                windowID: windowID
            )
        }
    }

    do {
        let (_, resultSuffix) = try actionResult.get()
        settleActionCursor(at: endCursorTarget)
        return resultSuffix
    } catch {
        settleActionCursor(at: endCursorTarget)
        throw error
    }
}

private func dispatchDragTargeted(
    from start: CGPoint,
    to end: CGPoint,
    pid: pid_t,
    windowLocalStart: CGPoint,
    windowLocalEnd: CGPoint,
    windowBounds: CGRect,
    windowID: CGWindowID
) throws {
    guard Thread.isMainThread, VisualCursorSupport.isEnabled else {
        try InputSimulation.dragTargeted(
            from: start,
            to: end,
            pid: pid,
            windowLocalStart: windowLocalStart,
            windowLocalEnd: windowLocalEnd,
            windowBounds: windowBounds,
            windowID: windowID
        )
        return
    }

    let resultBox = DragDispatchResultBox()
    DispatchQueue.global(qos: .userInitiated).async {
        resultBox.complete(Result {
            try InputSimulation.dragTargeted(
                from: start,
                to: end,
                pid: pid,
                windowLocalStart: windowLocalStart,
                windowLocalEnd: windowLocalEnd,
                windowBounds: windowBounds,
                windowID: windowID
            )
        })
    }
    try waitForDragDispatchResult(resultBox).get()
}

private final class DragDispatchResultBox: @unchecked Sendable {
    private let lock = NSLock()
    private var storedResult: Result<Void, Error>?

    func complete(_ result: Result<Void, Error>) {
        lock.lock()
        storedResult = result
        lock.unlock()
    }

    func result() -> Result<Void, Error>? {
        lock.lock()
        let result = storedResult
        lock.unlock()
        return result
    }
}

private func waitForDragDispatchResult(_ resultBox: DragDispatchResultBox) -> Result<Void, Error> {
    while true {
        if let result = resultBox.result() {
            return result
        }

        _ = RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(1.0 / 240.0))
    }
}

private func validateDragScreenshotPointIsFinite(_ point: CGPoint) throws {
    guard point.x.isFinite, point.y.isFinite else {
        throw ComputerUseError.invalidArguments("drag coordinates must be finite.")
    }
}

private func dragScreenshotPixelSize(_ snapshot: AppSnapshot) throws -> CGSize {
    guard let size = snapshot.screenshotPixelSize ?? snapshot.screenshotPNGData.flatMap(pngPixelSize),
          size.width.isFinite,
          size.height.isFinite,
          size.width > 0,
          size.height > 0
    else {
        throw ComputerUseError.stateUnavailable("snapshot has no screenshot dimensions for coordinate drag; run get_app_state again")
    }

    return size
}

private func validateDragScreenshotPoint(_ point: CGPoint, in size: CGSize) throws {
    guard point.x >= 0,
          point.y >= 0,
          point.x < size.width,
          point.y < size.height
    else {
        throw ComputerUseError.invalidArguments("drag coordinates are outside the screenshot bounds.")
    }
}

private extension String {
    var nilIfEmpty: String? {
        isEmpty ? nil : self
    }
}

private func moveActionCursor(to target: VisualCursorTarget?) {
    guard let target else {
        return
    }

    VisualCursorSupport.performOnMain {
        SoftwareCursorOverlay.moveCursor(to: target.point, in: target.window)
    }
}

private func settleActionCursor(at target: VisualCursorTarget?) {
    guard let target else {
        return
    }

    VisualCursorSupport.performOnMain {
        SoftwareCursorOverlay.settle(at: target.point, in: target.window)
    }
}

private func animateActionCursorDrag(from start: VisualCursorTarget, to end: VisualCursorTarget) {
    guard VisualCursorSupport.isEnabled else {
        return
    }

    VisualCursorSupport.performOnMain {
        SoftwareCursorOverlay.animateDrag(
            from: start.point,
            to: end.point,
            duration: TimeInterval(InputSimulation.defaultDragDurationMilliseconds) / 1_000,
            in: end.window
        )
    }
}

private func pulseActionCursor(at target: VisualCursorTarget?) {
    guard let target else {
        return
    }

    VisualCursorSupport.performOnMain {
        SoftwareCursorOverlay.pulseAction(at: target.point, in: target.window)
    }
}

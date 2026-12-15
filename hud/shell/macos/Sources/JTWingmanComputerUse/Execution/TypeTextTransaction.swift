import ApplicationServices
import CoreGraphics
import Foundation

enum TypeTextEffect: String, Equatable, Sendable {
    case confirmed
    case partial
    case unverifiable
    case indeterminate
    case refused
    case failed
}

enum TypeTextSurface: String, Equatable, Sendable {
    case native
    case web
    case unknown
}

enum TypeTextTarget {
    case implicitFocused
    case element(AXUIElement, handle: String)
    case coordinates(CGPoint)

    var description: String {
        switch self {
        case .implicitFocused:
            "focused_element"
        case .element:
            "element"
        case .coordinates:
            "coordinates"
        }
    }
}

struct TypeTextRouteAttempt: Equatable, Sendable {
    let route: String
    let targetResolution: String
    let dispatchOutcome: String
    let observedEffect: TypeTextEffect
    let verificationMethod: String
    let fallbackReason: String?

    var structuredValue: ToolResultStructuredValue {
        .object([
            "route": .string(route),
            "target_resolution": .string(targetResolution),
            "dispatch_outcome": .string(dispatchOutcome),
            "observed_effect": .string(observedEffect.rawValue),
            "verified": .bool(observedEffect == .confirmed),
            "verification_method": .string(verificationMethod),
            "fallback_reason": fallbackReason.map(
                ToolResultStructuredValue.string
            ) ?? .null,
        ])
    }
}

struct TypeTextOutcome {
    let detail: String
    let path: String
    let effect: TypeTextEffect
    let surface: TypeTextSurface
    let requestedCharacters: Int
    let deliveredCharacters: Int?
    let dispatched: Bool
    let retryable: Bool
    let verificationMethod: String
    let routeAttempts: [TypeTextRouteAttempt]
    let foregroundActivated: Bool
    let restorationStatus: ForegroundRestorationStatus
    let legacyPath: TextDeliveryPath

    var verified: Bool {
        effect == .confirmed
    }

    var isError: Bool {
        switch effect {
        case .confirmed, .unverifiable:
            restorationStatus == .failed
        case .partial, .indeterminate, .refused, .failed:
            true
        }
    }
}

struct TypeTextInsertionExpectation: Equatable, Sendable {
    let before: String
    let requested: String
    let selectionRange: CFRange
    let expected: String

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.before == rhs.before
            && lhs.requested == rhs.requested
            && lhs.selectionRange.location == rhs.selectionRange.location
            && lhs.selectionRange.length == rhs.selectionRange.length
            && lhs.expected == rhs.expected
    }

    init?(before: String, requested: String, selectionRange: CFRange) {
        guard selectionRange.location >= 0,
              selectionRange.length >= 0
        else {
            return nil
        }
        let beforeUnits = Array(before.utf16)
        let lower = selectionRange.location
        let upperResult = lower.addingReportingOverflow(
            selectionRange.length
        )
        let upper = upperResult.partialValue
        guard !upperResult.overflow,
              lower <= beforeUnits.count,
              upper <= beforeUnits.count,
              typeTextIsUTF16Boundary(beforeUnits, at: lower),
              typeTextIsUTF16Boundary(beforeUnits, at: upper)
        else {
            return nil
        }
        var expectedUnits = Array(beforeUnits[..<lower])
        expectedUnits.append(contentsOf: requested.utf16)
        expectedUnits.append(contentsOf: beforeUnits[upper...])

        self.before = before
        self.requested = requested
        self.selectionRange = selectionRange
        self.expected = String(decoding: expectedUnits, as: UTF16.self)
    }

    func progress(after: String?) -> TypedProgress {
        guard let after else {
            return .unverifiable
        }
        if typeTextUTF16Equal(after, expected) {
            return .complete
        }
        if typeTextUTF16Equal(after, before) {
            return .unchanged
        }

        let beforeUnits = Array(before.utf16)
        let afterUnits = Array(after.utf16)
        let prefix = Array(beforeUnits[..<selectionRange.location])
        let suffixStart = selectionRange.location + selectionRange.length
        let suffix = Array(beforeUnits[suffixStart...])
        guard afterUnits.count >= prefix.count + suffix.count,
              afterUnits.starts(with: prefix),
              afterUnits.suffix(suffix.count).elementsEqual(suffix)
        else {
            return .unverifiable
        }

        let insertedUpper = afterUnits.count - suffix.count
        let inserted = String(
            decoding: afterUnits[prefix.count..<insertedUpper],
            as: UTF16.self
        )
        guard !inserted.isEmpty,
              let delivered = requestedPrefixLength(
                  matching: inserted,
                  in: requested
              )
        else {
            return .unverifiable
        }
        return delivered == requested.count
            ? .complete
            : .partial(delivered)
    }
}

private func requestedPrefixLength(
    matching inserted: String,
    in requested: String
) -> Int? {
    let insertedUnits = Array(inserted.utf16)
    var prefixUTF16Count = 0
    var graphemeCount = 0
    for character in requested {
        prefixUTF16Count += String(character).utf16.count
        graphemeCount += 1
        if prefixUTF16Count == insertedUnits.count {
            return requested.utf16.prefix(prefixUTF16Count)
                .elementsEqual(insertedUnits)
                ? graphemeCount
                : nil
        }
        if prefixUTF16Count > insertedUnits.count {
            return nil
        }
    }
    return nil
}

private func typeTextIsUTF16Boundary(
    _ units: [UInt16],
    at index: Int
) -> Bool {
    guard index > 0, index < units.count else {
        return true
    }
    return !(0xD800...0xDBFF).contains(units[index - 1])
        || !(0xDC00...0xDFFF).contains(units[index])
}

private func typeTextUTF16Equal(_ lhs: String, _ rhs: String) -> Bool {
    lhs.utf16.elementsEqual(rhs.utf16)
}

private enum SelectedTextCapability {
    case settable
    case unsupported
    case failed(AXError)

    var diagnostic: String {
        switch self {
        case .settable:
            "settable"
        case .unsupported:
            "reported_unsupported"
        case .failed(let error):
            "query_failed_\(error.rawValue)"
        }
    }

    var isSettable: Bool {
        if case .settable = self {
            return true
        }
        return false
    }
}

enum TypeTextAXPostDispatchDecision: Equatable {
    case safeKeyboardFallback
    case complete
    case partial(Int)
    case indeterminate
}

func typeTextAXPostDispatchDecision(
    setResult: AXError,
    trustedProgress: TypedProgress?
) -> TypeTextAXPostDispatchDecision {
    guard setResult == .success else {
        return .safeKeyboardFallback
    }
    guard let trustedProgress else {
        return .indeterminate
    }
    switch trustedProgress {
    case .complete:
        return .complete
    case .partial(let delivered):
        return .partial(delivered)
    case .unchanged:
        return .safeKeyboardFallback
    case .unverifiable:
        return .indeterminate
    }
}

func typeTextAllowsAddressedTarget(
    explicitlyAddressed: Bool,
    reportsTextInputRole: Bool,
    physicalScreenSharing: Bool = false
) -> Bool {
    explicitlyAddressed || reportsTextInputRole || physicalScreenSharing
}

func typeTextShouldAttemptAXInsertion(
    explicitlyAddressed: Bool,
    trustedExpectationAvailable: Bool,
    containsLiteralControls: Bool = false,
    selectedTextSettable: Bool = false
) -> Bool {
    explicitlyAddressed
        || trustedExpectationAvailable
        || (containsLiteralControls && selectedTextSettable)
}

func typeTextContainsLiteralControls(_ text: String) -> Bool {
    text.unicodeScalars.contains { scalar in
        scalar.value <= 0x001F || (0x007F...0x009F).contains(scalar.value)
    }
}

func typeTextContainsOnlyPasteSafeLiteralControls(_ text: String) -> Bool {
    var foundControl = false
    for scalar in text.unicodeScalars {
        let isControl = scalar.value <= 0x001F
            || (0x007F...0x009F).contains(scalar.value)
        guard isControl else { continue }
        foundControl = true
        guard scalar.value == 0x0009 || scalar.value == 0x000A else {
            return false
        }
    }
    return foundControl
}

private enum AtomicAXTypeTextResult {
    case finished(TypeTextOutcome)
    case safeKeyboardFallback(
        attempts: [TypeTextRouteAttempt],
        reason: String
    )
}

private enum ConditionedAXValueTypeTextResult {
    case finished(TypeTextOutcome)
    case unavailable(attempts: [TypeTextRouteAttempt], reason: String)
}

private struct ResolvedTypeTextTarget {
    let element: AXUIElement?
    let surface: TypeTextSurface
    let secure: Bool
    let acceptsKeyboardText: Bool
}

private struct PreparedTypeTextPixelFocus {
    let point: ResolvedScreenshotPoint
    let windowBounds: CGRect
    let target: ResolvedTypeTextTarget
}

extension ValueEditing {
    @discardableResult
    static func typeText(
        _ text: String,
        in snapshot: AppSnapshot
    ) throws -> TextDeliveryPath {
        try typeTextOutcome(
            text,
            in: snapshot,
            deliveryMode: .background
        ).legacyPath
    }

    static func typeTextOutcome(
        _ text: String,
        in snapshot: AppSnapshot,
        deliveryMode: TextDeliveryMode = .background,
        target: TypeTextTarget = .implicitFocused,
        delayMilliseconds: Int = InputSimulation
            .defaultTypeTextDelayMilliseconds,
        gateAlreadyHeld: Bool = false
    ) throws -> TypeTextOutcome {
        if !gateAlreadyHeld {
            try RoutedWindowInputDispatchGate.acquireCancellable(
                processIdentifier: snapshot.app.pid
            )
            defer {
                RoutedWindowInputDispatchGate.release(
                    processIdentifier: snapshot.app.pid
                )
            }
            return try typeTextOutcome(
                text,
                in: snapshot,
                deliveryMode: deliveryMode,
                target: target,
                delayMilliseconds: delayMilliseconds,
                gateAlreadyHeld: true
            )
        }

        let sanitized = TextPayloadSanitizer
            .stripTrailingAgentProtocolTags(text)
        let requestedCharacters = sanitized.count
        let containsLiteralControls = typeTextContainsLiteralControls(
            sanitized
        )
        let containsOnlyPasteSafeLiteralControls =
            typeTextContainsOnlyPasteSafeLiteralControls(sanitized)
        guard !sanitized.isEmpty else {
            return emptyTypeTextOutcome()
        }
        guard (0...TypeTextConfiguration.maximumDelayMilliseconds)
            .contains(delayMilliseconds)
        else {
            return typeTextRefusal(
                "type_text delay_ms must be between 0 and \(TypeTextConfiguration.maximumDelayMilliseconds).",
                requestedCharacters: requestedCharacters,
                target: target
            )
        }
        guard let windowID = snapshot.targetWindowID else {
            return typeTextRefusal(
                "type_text requires an exact target window. Run `get_app_state` again.",
                requestedCharacters: requestedCharacters,
                target: target
            )
        }
        let initialWindowFacts = ExactWindowAXTarget.typeTextWindowFacts(
            processIdentifier: snapshot.app.pid,
            windowID: windowID
        )
        guard initialWindowFacts.targetIsSemanticReady else {
            return typeTextRefusal(
                "The exact target window is stale or no longer owned by the app.",
                requestedCharacters: requestedCharacters,
                target: target
            )
        }
        let semanticOnlyHiddenTarget: Bool
        if deliveryMode == .background,
           case .element = target,
           !initialWindowFacts.targetIsReady
        {
            semanticOnlyHiddenTarget = true
        } else {
            semanticOnlyHiddenTarget = false
            guard initialWindowFacts.targetIsReady else {
                return typeTextRefusal(
                    "Keyboard and pointer type_text require an on-screen, unminimized exact target window.",
                    requestedCharacters: requestedCharacters,
                    target: target
                )
            }
        }
        let isTerminal = TerminalBundleDetection.isTerminalBundleID(
            snapshot.app.bundleIdentifier
        )
        let screenSharingPolicy = screenSharingTypeTextDeliveryPolicy(
            bundleIdentifier: snapshot.app.bundleIdentifier,
            deliveryMode: deliveryMode
        )
        let isScreenSharing = screenSharingPolicy != .ordinary
        if screenSharingPolicy == .refuseBackground {
            return typeTextRefusal(
                "Screen Sharing text input requires delivery_mode set to foreground so physical key transitions can be guarded by exact-window activation and restoration.",
                requestedCharacters: requestedCharacters,
                target: target
            )
        }
        var attempts: [TypeTextRouteAttempt] = []
        var resolved = resolveInitialTypeTextTarget(
            target,
            snapshot: snapshot,
            windowID: windowID
        )
        let preparedPixelFocus: PreparedTypeTextPixelFocus?
        if case .coordinates(let point) = target {
            do {
                preparedPixelFocus = try prepareTypeTextPixelFocus(
                    point,
                    snapshot: snapshot
                )
                resolved = preparedPixelFocus?.target ?? resolved
            } catch {
                return typeTextRefusal(
                    (error as? LocalizedError)?.errorDescription
                        ?? String(describing: error),
                    requestedCharacters: requestedCharacters,
                    target: target
                )
            }
        } else if resolved.surface == .web,
                  explicitlyAddressesElement(target)
        {
            guard resolved.acceptsKeyboardText else {
                return typeTextRefusal(
                    "The addressed web element is not an exposed text-input control.",
                    requestedCharacters: requestedCharacters,
                    target: target,
                    surface: resolved.surface
                )
            }
            // Web AXSelectedText can change the exposed AX value without
            // delivering renderer input events. Focus the addressed element
            // through the proven exact-window pointer route instead.
            do {
                preparedPixelFocus = try prepareTypeTextElementPixelFocus(
                    resolved,
                    snapshot: snapshot
                )
            } catch {
                return typeTextRefusal(
                    (error as? LocalizedError)?.errorDescription
                        ?? String(describing: error),
                    requestedCharacters: requestedCharacters,
                    target: target,
                    surface: resolved.surface
                )
            }
        } else {
            preparedPixelFocus = nil
            guard resolved.element != nil || isScreenSharing else {
                return typeTextRefusal(
                    "The requested exact window has no live matching text target.",
                    requestedCharacters: requestedCharacters,
                    target: target
                )
            }
            let explicitlyAddressedElement: Bool
            if case .element = target {
                explicitlyAddressedElement = true
            } else {
                explicitlyAddressedElement = false
            }
            guard typeTextAllowsAddressedTarget(
                explicitlyAddressed: explicitlyAddressedElement,
                reportsTextInputRole: resolved.acceptsKeyboardText,
                physicalScreenSharing: isScreenSharing
            )
            else {
                return typeTextRefusal(
                    "The requested live element is not a text-input control.",
                    requestedCharacters: requestedCharacters,
                    target: target,
                    surface: resolved.surface
                )
            }
        }
        let targetVerificationMethod: String
        switch target {
        case .coordinates:
            targetVerificationMethod =
                "snapshot_bound_coordinates_and_live_window"
        case .element where preparedPixelFocus != nil:
            targetVerificationMethod =
                "snapshot_bound_element_and_live_window"
        case .implicitFocused, .element:
            targetVerificationMethod = "live_exact_window_element"
        }
        attempts.append(TypeTextRouteAttempt(
            route: "target_preflight",
            targetResolution: target.description,
            dispatchOutcome: "not_dispatched",
            observedEffect: .confirmed,
            verificationMethod: targetVerificationMethod,
            fallbackReason: nil
        ))
        var safeAXFallbackReason: String?
        if deliveryMode == .background,
           !isTerminal,
           case .coordinates = target
        {
            // Pixel focus is itself the sole focus-preparation route; text is
            // always synthesized afterward under the same transaction lease.
        } else if deliveryMode == .background,
                  !isTerminal,
                  let element = resolved.element,
                  resolved.surface != .web,
                  (resolved.surface == .native || explicitlyAddressesElement(target))
        {
            let before = typeTextStringValue(element)
            let selection = typeTextSelectedRange(element)
            let expectation: TypeTextInsertionExpectation?
            if resolved.surface == .native, !resolved.secure {
                expectation = before.flatMap { before in
                    selection.flatMap {
                        TypeTextInsertionExpectation(
                            before: before,
                            requested: sanitized,
                            selectionRange: $0
                        )
                    }
                }
            } else {
                expectation = nil
            }
            let capability = selectedTextCapability(element)
            if typeTextShouldAttemptAXInsertion(
                explicitlyAddressed: explicitlyAddressesElement(target),
                trustedExpectationAvailable: expectation != nil,
                containsLiteralControls: containsLiteralControls,
                selectedTextSettable: capability.isSettable
            ) {
                let result = performAtomicAXTypeText(
                    sanitized,
                    element: element,
                    expectation: expectation,
                    surface: resolved.surface,
                    processIdentifier: snapshot.app.pid,
                    windowID: windowID,
                    requestedCharacters: requestedCharacters,
                    priorAttempts: attempts,
                    capability: capability
                )
                switch result {
                case .finished(let outcome):
                    return outcome
                case .safeKeyboardFallback(let updatedAttempts, let reason):
                    attempts = updatedAttempts
                    safeAXFallbackReason = reason
                }
            } else if resolved.secure {
                attempts.append(TypeTextRouteAttempt(
                    route: "ax_selected_text",
                    targetResolution: "resolved",
                    dispatchOutcome: "not_dispatched",
                    observedEffect: .refused,
                    verificationMethod: "secure_field_preflight",
                    fallbackReason: "secure_implicit_target"
                ))
            } else {
                attempts.append(TypeTextRouteAttempt(
                    route: "ax_selected_text",
                    targetResolution: "resolved",
                    dispatchOutcome: "not_dispatched",
                    observedEffect: .refused,
                    verificationMethod: "exact_expected_value_preflight",
                    fallbackReason: "implicit_native_value_or_selection_unreadable"
                ))
            }
        } else if deliveryMode == .background, !isTerminal {
            attempts.append(TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: resolved.element == nil
                    ? "not_resolved"
                    : "resolved",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "surface_preflight",
                fallbackReason: resolved.surface == .web
                    ? "web_surface"
                    : "unknown_or_unreadable_surface"
            ))
        }

        if deliveryMode == .background,
           !isTerminal,
           !isScreenSharing,
           !semanticOnlyHiddenTarget,
           resolved.surface == .native,
           !resolved.secure,
           typeTextTargetIsImplicitlyFocused(target)
        {
            switch performConditionedAXValueTypeText(
                sanitized,
                snapshot: snapshot,
                windowID: windowID,
                requestedCharacters: requestedCharacters,
                priorAttempts: attempts
            ) {
            case .finished(let outcome):
                return outcome
            case .unavailable(let updatedAttempts, let reason):
                attempts = updatedAttempts
                safeAXFallbackReason = reason
            }
        }

        if semanticOnlyHiddenTarget {
            return typeTextRefusal(
                safeAXFallbackReason.map {
                    "AXSelectedText \($0), but keyboard fallback is unavailable while the exact target window is hidden or minimized."
                } ?? "The hidden or minimized exact target supports semantic insertion only, and no semantic insertion was available.",
                requestedCharacters: requestedCharacters,
                target: target,
                attempts: attempts,
                surface: resolved.surface
            )
        }

        let usesForegroundLiteralPaste = containsLiteralControls
            && containsOnlyPasteSafeLiteralControls
            && deliveryMode == .foreground
            && !resolved.secure
            && !isScreenSharing
            && typeTextTargetIsImplicitlyFocused(target)
            && resolved.element != nil
        if containsLiteralControls && !usesForegroundLiteralPaste {
            let reason: String
            if !containsOnlyPasteSafeLiteralControls {
                reason = "type_text supports literal control insertion only for newline and tab; other control characters remain refused."
            } else if resolved.secure {
                reason = "type_text refuses literal newline and tab insertion into secure fields."
            } else if isScreenSharing {
                reason = "Screen Sharing cannot safely paste literal newline or tab characters."
            } else if deliveryMode != .foreground {
                reason = "Literal newline and tab insertion requires delivery_mode set to foreground when verified AXSelectedText insertion is unavailable."
            } else {
                reason = "Literal newline and tab paste requires the implicitly focused exact-window text element."
            }
            return typeTextRefusal(
                reason,
                requestedCharacters: requestedCharacters,
                target: target,
                attempts: attempts,
                surface: resolved.surface
            )
        }

        if !usesForegroundLiteralPaste {
            let assessment = isScreenSharing
                ? InputSimulation.physicalTypeTextSynthesisAssessment(
                    requestedCharacters: requestedCharacters,
                    delayMilliseconds: delayMilliseconds
                )
                : InputSimulation.typeTextSynthesisAssessment(
                    text: sanitized,
                    delayMilliseconds: delayMilliseconds
                )
            guard assessment.isAllowed else {
                return typeTextRefusal(
                    "Character synthesis would exceed the bounded execution budget. Retry with at most \(assessment.maximumSafeGraphemes) grapheme(s) at delay_ms \(delayMilliseconds).",
                    requestedCharacters: requestedCharacters,
                    target: target,
                    attempts: attempts,
                    surface: resolved.surface
                )
            }
            do {
                if isScreenSharing {
                    _ = try InputSimulation.physicalUSKeyboardKeys(for: sanitized)
                } else {
                    _ = try InputSimulation.keyboardUnicodePayloads(for: sanitized)
                }
            } catch {
                return typeTextRefusal(
                    (error as? LocalizedError)?.errorDescription
                        ?? String(describing: error),
                    requestedCharacters: requestedCharacters,
                    target: target,
                    attempts: attempts,
                    surface: resolved.surface
                )
            }
        }

        let applicationPolicy = typeTextApplicationKeyboardPolicy(
            bundleIdentifier: snapshot.app.bundleIdentifier,
            bundleURL: snapshot.app.runningApplication.bundleURL,
            text: sanitized
        )
        let routeFacts = ExactWindowAXTarget.typeTextWindowFacts(
            processIdentifier: snapshot.app.pid,
            windowID: windowID
        )
        let route = typeTextKeyboardRoute(
            facts: routeFacts,
            deliveryMode: deliveryMode,
            applicationPolicy: applicationPolicy
        )
        if case .refused(let reason) = route {
            return typeTextRefusal(
                reason,
                requestedCharacters: requestedCharacters,
                target: target,
                attempts: attempts + [TypeTextRouteAttempt(
                    route: "keyboard_route_policy",
                    targetResolution: target.description,
                    dispatchOutcome: "not_dispatched",
                    observedEffect: .refused,
                    verificationMethod: "fresh_window_facts",
                    fallbackReason: reason
                )],
                surface: resolved.surface
            )
        }

        if deliveryMode == .foreground {
            let session: VerifiedForegroundSession
            do {
                session = try SkyLightEventPoster
                    .beginVerifiedForegroundSession(
                        targetPID: snapshot.app.pid,
                        windowID: windowID
                    )
            } catch {
                let startError = error as? ForegroundSessionStartError
                let restoration = startError?.restorationStatus
                    ?? .notRequired
                let activationMayHaveOccurred = startError?
                    .activationMayHaveOccurred ?? false
                return TypeTextOutcome(
                    detail: (error as? LocalizedError)?.errorDescription
                        ?? String(describing: error),
                    path: "foreground_session",
                    effect: restoration == .failed ? .failed : .refused,
                    surface: resolved.surface,
                    requestedCharacters: requestedCharacters,
                    deliveredCharacters: nil,
                    dispatched: false,
                    retryable: false,
                    verificationMethod: "frontmost_and_focused_window",
                    routeAttempts: attempts + [TypeTextRouteAttempt(
                        route: "foreground_session",
                        targetResolution: "resolved",
                        dispatchOutcome: activationMayHaveOccurred
                            ? (restoration == .restored
                                ? "activation_indeterminate_restored"
                                : "activation_indeterminate_restoration_failed")
                            : "not_dispatched",
                    observedEffect: restoration == .failed
                        ? .failed
                        : .refused,
                        verificationMethod: "frontmost_and_focused_window",
                        fallbackReason: "foreground_invariant_failed"
                    )],
                    foregroundActivated: false,
                    restorationStatus: restoration,
                    legacyPath: .keyboard(verified: false)
                )
            }

            attempts.append(TypeTextRouteAttempt(
                route: "foreground_session",
                targetResolution: "resolved",
                dispatchOutcome: session.activated
                    ? "activated"
                    : "not_required",
                observedEffect: .confirmed,
                verificationMethod: "actual_front_process_and_exact_focused_window",
                fallbackReason: nil
            ))

            let foregroundKeyboardRoute: TypeTextKeyboardRoute
            if resolved.surface == .native,
               routeFacts.exactWindowRoutingAvailable
            {
                // Native PID events can emit a spurious leading key while a
                // just-activated window settles. The exact-window route is
                // already available and remains pinned through restoration.
                foregroundKeyboardRoute = .exactWindow
            } else {
                foregroundKeyboardRoute = .process
            }

            var outcome: TypeTextOutcome
            if usesForegroundLiteralPaste {
                outcome = performForegroundLiteralPasteTypeText(
                    sanitized,
                    snapshot: snapshot,
                    windowID: windowID,
                    resolved: resolved,
                    priorAttempts: attempts,
                    foregroundActivated: session.activated
                )
            } else {
                outcome = performKeyboardTypeText(
                    sanitized,
                    snapshot: snapshot,
                    windowID: windowID,
                    target: target,
                    initialResolvedTarget: resolved,
                    preparedPixelFocus: preparedPixelFocus,
                    route: foregroundKeyboardRoute,
                    deliveryMode: deliveryMode,
                    applicationPolicy: applicationPolicy,
                    delayMilliseconds: delayMilliseconds,
                    gateAlreadyHeld: gateAlreadyHeld,
                    priorAttempts: attempts,
                    foregroundActivated: session.activated,
                    usesPhysicalScreenSharingRoute: isScreenSharing
                )
            }
            let restoration = session.restore()
            outcome = outcomeWithRestoration(
                outcome,
                restorationStatus: restoration,
                foregroundActivated: session.activated
            )
            return outcome
        }

        return performKeyboardTypeText(
            sanitized,
            snapshot: snapshot,
            windowID: windowID,
            target: target,
            initialResolvedTarget: resolved,
            preparedPixelFocus: preparedPixelFocus,
            route: route,
            deliveryMode: deliveryMode,
            applicationPolicy: applicationPolicy,
            delayMilliseconds: delayMilliseconds,
            gateAlreadyHeld: gateAlreadyHeld,
            priorAttempts: attempts,
            foregroundActivated: false,
            usesPhysicalScreenSharingRoute: false
        )
    }
}

private func performAtomicAXTypeText(
    _ text: String,
    element: AXUIElement,
    expectation: TypeTextInsertionExpectation?,
    surface: TypeTextSurface,
    processIdentifier: pid_t,
    windowID: CGWindowID,
    requestedCharacters: Int,
    priorAttempts: [TypeTextRouteAttempt],
    capability: SelectedTextCapability
) -> AtomicAXTypeTextResult {
    guard !Task.isCancelled else {
        return .finished(typeTextAXPreflightRefusal(
            "AXSelectedText was cancelled before dispatch.",
            surface: surface,
            requestedCharacters: requestedCharacters,
            priorAttempts: priorAttempts,
            fallbackReason: "cancelled"
        ))
    }
    guard typeTextAXTargetIsCurrent(
        element: element,
        processIdentifier: processIdentifier,
        windowID: windowID
    ) else {
        return .finished(typeTextAXPreflightRefusal(
            "The exact AX text target changed before dispatch.",
            surface: surface,
            requestedCharacters: requestedCharacters,
            priorAttempts: priorAttempts,
            fallbackReason: "target_changed"
        ))
    }
    if let expectation,
       !typeTextAXExpectationIsCurrent(
           element: element,
           expectation: expectation,
           processIdentifier: processIdentifier,
           windowID: windowID
       )
    {
        return .finished(typeTextAXPreflightRefusal(
            "The exact AX value or selection changed before dispatch.",
            surface: surface,
            requestedCharacters: requestedCharacters,
            priorAttempts: priorAttempts,
            fallbackReason: "value_or_selection_changed"
        ))
    }
    guard !Task.isCancelled else {
        return .finished(typeTextAXPreflightRefusal(
            "AXSelectedText was cancelled before dispatch.",
            surface: surface,
            requestedCharacters: requestedCharacters,
            priorAttempts: priorAttempts,
            fallbackReason: "cancelled"
        ))
    }
    let result = AXUIElementSetAttributeValue(
        element,
        kAXSelectedTextAttribute as CFString,
        text as CFString
    )
    guard result == .success else {
        precondition(
            typeTextAXPostDispatchDecision(
                setResult: result,
                trustedProgress: nil
            ) == .safeKeyboardFallback
        )
        return .safeKeyboardFallback(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "rejected",
                observedEffect: .refused,
                verificationMethod: "ax_set_result",
                fallbackReason: "ax_error_\(result.rawValue)_capability_\(capability.diagnostic)"
            )],
            reason: "was explicitly rejected with AX error \(result.rawValue)"
        )
    }

    guard let expectation else {
        precondition(
            typeTextAXPostDispatchDecision(
                setResult: result,
                trustedProgress: nil
            ) == .indeterminate
        )
        return .finished(TypeTextOutcome(
            detail: "AXSelectedText was accepted on an exact element, but trusted before/selection/readback evidence was unavailable; no keyboard fallback was attempted",
            path: "ax_selected_text",
            effect: .indeterminate,
            surface: surface,
            requestedCharacters: requestedCharacters,
            deliveredCharacters: nil,
            dispatched: true,
            retryable: false,
            verificationMethod: surface == .web
                ? "web_readback_untrusted"
                : "trusted_expectation_unavailable",
            routeAttempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "dispatched",
                observedEffect: .indeterminate,
                verificationMethod: surface == .web
                    ? "web_readback_untrusted"
                    : "trusted_expectation_unavailable",
                fallbackReason: "capability_\(capability.diagnostic)"
            )],
            foregroundActivated: false,
            restorationStatus: .notRequired,
            legacyPath: .selectedText
        ))
    }

    let progress = awaitTypeTextProgress(
        element: element,
        expectation: expectation,
        timeout: 0.500,
        requireFocusedIdentity: false,
        processIdentifier: processIdentifier,
        windowID: windowID
    )
    switch typeTextAXPostDispatchDecision(
        setResult: result,
        trustedProgress: progress
    ) {
    case .complete:
        return .finished(TypeTextOutcome(
            detail: "Inserted text with AXSelectedText and confirmed the exact expected value",
            path: "ax_selected_text",
            effect: .confirmed,
            surface: surface,
            requestedCharacters: requestedCharacters,
            deliveredCharacters: requestedCharacters,
            dispatched: true,
            retryable: false,
            verificationMethod: "exact_expected_value",
            routeAttempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "dispatched",
                observedEffect: .confirmed,
                verificationMethod: "exact_expected_value",
                fallbackReason: nil
            )],
            foregroundActivated: false,
            restorationStatus: .notRequired,
            legacyPath: .selectedText
        ))
    case .partial(let delivered):
        return .finished(TypeTextOutcome(
            detail: "AXSelectedText produced an exact requested-prefix replacement of \(delivered) grapheme(s)",
            path: "ax_selected_text",
            effect: .partial,
            surface: surface,
            requestedCharacters: requestedCharacters,
            deliveredCharacters: delivered,
            dispatched: true,
            retryable: true,
            verificationMethod: "exact_expected_prefix",
            routeAttempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "dispatched",
                observedEffect: .partial,
                verificationMethod: "exact_expected_prefix",
                fallbackReason: nil
            )],
            foregroundActivated: false,
            restorationStatus: .notRequired,
            legacyPath: .selectedText
        ))
    case .safeKeyboardFallback:
        return .safeKeyboardFallback(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "dispatched_no_change",
                observedEffect: .refused,
                verificationMethod: "exact_unchanged_value",
                fallbackReason: "trusted_native_value_unchanged"
            )],
            reason: "was accepted but trusted native readback proved that it changed nothing"
        )
    case .indeterminate:
        return .finished(TypeTextOutcome(
            detail: "AXSelectedText was accepted, but its exact effect could not be established; no keyboard fallback was attempted",
            path: "ax_selected_text",
            effect: .indeterminate,
            surface: surface,
            requestedCharacters: requestedCharacters,
            deliveredCharacters: nil,
            dispatched: true,
            retryable: false,
            verificationMethod: "exact_expected_value",
            routeAttempts: priorAttempts + [TypeTextRouteAttempt(
                route: "ax_selected_text",
                targetResolution: "resolved",
                dispatchOutcome: "dispatched",
                observedEffect: .indeterminate,
                verificationMethod: "exact_expected_value",
                fallbackReason: nil
            )],
            foregroundActivated: false,
            restorationStatus: .notRequired,
            legacyPath: .selectedText
        ))
    }
}

private func explicitlyAddressesElement(_ target: TypeTextTarget) -> Bool {
    if case .element = target {
        return true
    }
    return false
}

private func typeTextTargetIsImplicitlyFocused(
    _ target: TypeTextTarget
) -> Bool {
    if case .implicitFocused = target {
        return true
    }
    return false
}

private func typeTextAXTargetIsCurrent(
    element: AXUIElement,
    processIdentifier: pid_t,
    windowID: CGWindowID
) -> Bool {
    var elementPID: pid_t = 0
    return AXUIElementGetPid(element, &elementPID) == .success
        && elementPID == processIdentifier
        && ExactWindowAXTarget.windowID(of: element) == windowID
}

private func typeTextAXExpectationIsCurrent(
    element: AXUIElement,
    expectation: TypeTextInsertionExpectation,
    processIdentifier: pid_t,
    windowID: CGWindowID
) -> Bool {
    var elementPID: pid_t = 0
    guard AXUIElementGetPid(element, &elementPID) == .success,
          elementPID == processIdentifier,
          ExactWindowAXTarget.windowID(of: element) == windowID,
          typeTextSurface(of: element) == .native,
          !typeTextElementIsSecure(element),
          let currentValue = typeTextStringValue(element),
          typeTextUTF16Equal(currentValue, expectation.before),
          let currentRange = typeTextSelectedRange(element),
          currentRange.location == expectation.selectionRange.location,
          currentRange.length == expectation.selectionRange.length
    else {
        return false
    }
    return true
}

private func typeTextAXPreflightRefusal(
    _ detail: String,
    surface: TypeTextSurface,
    requestedCharacters: Int,
    priorAttempts: [TypeTextRouteAttempt],
    fallbackReason: String
) -> TypeTextOutcome {
    TypeTextOutcome(
        detail: detail,
        path: "ax_selected_text",
        effect: .refused,
        surface: surface,
        requestedCharacters: requestedCharacters,
        deliveredCharacters: 0,
        dispatched: false,
        retryable: false,
        verificationMethod: "exact_expected_value_preflight",
        routeAttempts: priorAttempts + [TypeTextRouteAttempt(
            route: "ax_selected_text",
            targetResolution: "stale",
            dispatchOutcome: "not_dispatched",
            observedEffect: .refused,
            verificationMethod: "exact_expected_value_preflight",
            fallbackReason: fallbackReason
        )],
        foregroundActivated: false,
        restorationStatus: .notRequired,
        legacyPath: .selectedText
    )
}

private func performConditionedAXValueTypeText(
    _ text: String,
    snapshot: AppSnapshot,
    windowID: CGWindowID,
    requestedCharacters: Int,
    priorAttempts: [TypeTextRouteAttempt]
) -> ConditionedAXValueTypeTextResult {
    let route = "ax_value_conditioned_bg"
    let lease: any TargetedWindowInputLeasing
    do {
        lease = try SystemTargetedWindowInputService()
            .beginWhileDispatchGateHeld(
                processIdentifier: snapshot.app.pid,
                windowID: windowID
            )
    } catch {
        let reason = (error as? LocalizedError)?.errorDescription
            ?? String(describing: error)
        return .unavailable(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: route,
                targetResolution: "not_conditioned",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "exact_window_command_focus",
                fallbackReason: reason
            )],
            reason: "background command focus was unavailable"
        )
    }

    var finished = false
    defer {
        if !finished {
            try? lease.finish()
        }
    }

    guard !Task.isCancelled,
          let element = ExactWindowAXTarget.focusedElement(
              processIdentifier: snapshot.app.pid,
              windowID: windowID
          ),
          typeTextSurface(of: element) == .native,
          !typeTextElementIsSecure(element),
          typeTextElementAcceptsKeyboardText(element),
          typeTextAttributeIsSettable(
              kAXValueAttribute,
              element: element
          ),
          typeTextAttributeIsSettable(
              kAXSelectedTextRangeAttribute,
              element: element
          ),
          let before = typeTextStringValue(element),
          let selection = typeTextSelectedRange(element),
          let expectation = TypeTextInsertionExpectation(
              before: before,
              requested: text,
              selectionRange: selection
          )
    else {
        do {
            try lease.finish()
            finished = true
        } catch {
            finished = true
            return .finished(typeTextConditionedAXValueFailure(
                "Background command focus could not be restored after semantic preflight.",
                requestedCharacters: requestedCharacters,
                priorAttempts: priorAttempts,
                fallbackReason: "command_focus_restoration_failed"
            ))
        }
        return .unavailable(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: route,
                targetResolution: "resolved",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "ax_value_and_selection_capabilities",
                fallbackReason: "value_or_selection_unavailable"
            )],
            reason: "conditioned AX value or selection was unavailable"
        )
    }

    let caretLocation = selection.location.addingReportingOverflow(
        text.utf16.count
    )
    guard !caretLocation.overflow else {
        try? lease.finish()
        finished = true
        return .unavailable(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: route,
                targetResolution: "resolved",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "utf16_selection_replacement",
                fallbackReason: "caret_location_overflow"
            )],
            reason: "the resulting caret location overflowed"
        )
    }
    var expectedCaret = CFRange(
        location: caretLocation.partialValue,
        length: 0
    )
    guard let expectedCaretValue = AXValueCreate(
        .cfRange,
        &expectedCaret
    ) else {
        try? lease.finish()
        finished = true
        return .unavailable(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: route,
                targetResolution: "resolved",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "utf16_selection_replacement",
                fallbackReason: "caret_value_creation_failed"
            )],
            reason: "the resulting caret value could not be created"
        )
    }

    let valueResult = AXUIElementSetAttributeValue(
        element,
        kAXValueAttribute as CFString,
        expectation.expected as CFString
    )
    guard valueResult == .success else {
        do {
            try lease.finish()
            finished = true
        } catch {
            finished = true
            return .finished(typeTextConditionedAXValueFailure(
                "Background command focus could not be restored after AXValue rejected the edit.",
                requestedCharacters: requestedCharacters,
                priorAttempts: priorAttempts,
                fallbackReason: "command_focus_restoration_failed"
            ))
        }
        return .unavailable(
            attempts: priorAttempts + [TypeTextRouteAttempt(
                route: route,
                targetResolution: "resolved",
                dispatchOutcome: "rejected",
                observedEffect: .refused,
                verificationMethod: "ax_set_result",
                fallbackReason: "ax_value_error_\(valueResult.rawValue)"
            )],
            reason: "AXValue rejected the conditioned edit"
        )
    }

    let rangeResult = AXUIElementSetAttributeValue(
        element,
        kAXSelectedTextRangeAttribute as CFString,
        expectedCaretValue
    )
    let progress = awaitTypeTextProgress(
        element: element,
        expectation: expectation,
        timeout: 0.500,
        requireFocusedIdentity: true,
        processIdentifier: snapshot.app.pid,
        windowID: windowID
    )
    let observedCaret = typeTextSelectedRange(element)
    let caretConfirmed = rangeResult == .success
        && observedCaret?.location == expectedCaret.location
        && observedCaret?.length == 0

    let restorationSucceeded: Bool
    do {
        try lease.finish()
        restorationSucceeded = true
    } catch {
        restorationSucceeded = false
    }
    finished = true

    let attempts = priorAttempts + [TypeTextRouteAttempt(
        route: route,
        targetResolution: "resolved",
        dispatchOutcome: "dispatched",
        observedEffect: progress == .complete
            && caretConfirmed
            && restorationSucceeded
            ? .confirmed
            : .indeterminate,
        verificationMethod: "exact_expected_value_and_caret",
        fallbackReason: !restorationSucceeded
            ? "command_focus_restoration_failed"
            : (!caretConfirmed ? "caret_not_confirmed" : nil)
    )]

    if progress == .complete, caretConfirmed, restorationSucceeded {
        return .finished(TypeTextOutcome(
            detail: "Inserted text with a conditioned AXValue replacement and confirmed the exact value and caret without foreground activation",
            path: route,
            effect: .confirmed,
            surface: .native,
            requestedCharacters: requestedCharacters,
            deliveredCharacters: requestedCharacters,
            dispatched: true,
            retryable: false,
            verificationMethod: "exact_expected_value_and_caret",
            routeAttempts: attempts,
            foregroundActivated: false,
            restorationStatus: .notRequired,
            legacyPath: .selectedText
        ))
    }

    return .finished(TypeTextOutcome(
        detail: "AXValue accepted the conditioned edit, but its exact value, caret, or command-focus restoration could not be confirmed",
        path: route,
        effect: .indeterminate,
        surface: .native,
        requestedCharacters: requestedCharacters,
        deliveredCharacters: progress == .complete
            ? requestedCharacters
            : nil,
        dispatched: true,
        retryable: false,
        verificationMethod: "exact_expected_value_and_caret",
        routeAttempts: attempts,
        foregroundActivated: false,
        restorationStatus: restorationSucceeded ? .notRequired : .failed,
        legacyPath: .selectedText
    ))
}

private func typeTextAttributeIsSettable(
    _ attribute: String,
    element: AXUIElement
) -> Bool {
    var settable = DarwinBoolean(false)
    return AXUIElementIsAttributeSettable(
        element,
        attribute as CFString,
        &settable
    ) == .success && settable.boolValue
}

private func typeTextConditionedAXValueFailure(
    _ detail: String,
    requestedCharacters: Int,
    priorAttempts: [TypeTextRouteAttempt],
    fallbackReason: String
) -> TypeTextOutcome {
    TypeTextOutcome(
        detail: detail,
        path: "ax_value_conditioned_bg",
        effect: .failed,
        surface: .native,
        requestedCharacters: requestedCharacters,
        deliveredCharacters: 0,
        dispatched: false,
        retryable: false,
        verificationMethod: "exact_window_command_focus",
        routeAttempts: priorAttempts + [TypeTextRouteAttempt(
            route: "ax_value_conditioned_bg",
            targetResolution: "resolved",
            dispatchOutcome: "not_dispatched",
            observedEffect: .failed,
            verificationMethod: "exact_window_command_focus",
            fallbackReason: fallbackReason
        )],
        foregroundActivated: false,
        restorationStatus: .failed,
        legacyPath: .selectedText
    )
}

private func performForegroundLiteralPasteTypeText(
    _ text: String,
    snapshot: AppSnapshot,
    windowID: CGWindowID,
    resolved: ResolvedTypeTextTarget,
    priorAttempts: [TypeTextRouteAttempt],
    foregroundActivated: Bool
) -> TypeTextOutcome {
    var attempts = priorAttempts
    guard let element = resolved.element,
          typeTextFocusedElementMatches(
              element,
              processIdentifier: snapshot.app.pid,
              windowID: windowID
          )
    else {
        return TypeTextOutcome(
            detail: "The exact text element was not focused after foreground activation; no paste command was posted",
            path: "exact_window_paste_fg",
            effect: .refused,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: 0,
            dispatched: false,
            retryable: false,
            verificationMethod: "exact_focused_element",
            routeAttempts: attempts + [TypeTextRouteAttempt(
                route: "literal_paste_focus",
                targetResolution: "stale",
                dispatchOutcome: "not_dispatched",
                observedEffect: .refused,
                verificationMethod: "exact_focused_element",
                fallbackReason: "focus_not_confirmed"
            )],
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }

    let expectation: TypeTextInsertionExpectation?
    if resolved.surface == .native, !resolved.secure {
        expectation = typeTextStringValue(element).flatMap { before in
            typeTextSelectedRange(element).flatMap {
                TypeTextInsertionExpectation(
                    before: before,
                    requested: text,
                    selectionRange: $0
                )
            }
        }
    } else {
        expectation = nil
    }

    var commandStarted = false
    let restoration: LiteralTextPasteboardRestoration
    do {
        restoration = try LiteralTextPasteboard.dispatch(text) {
            commandStarted = true
            try InputSimulation.pressKeyRouted(
                "command+v",
                pid: snapshot.app.pid,
                windowID: windowID
            )
        }.restoration
    } catch {
        let detail = (error as? LocalizedError)?.errorDescription
            ?? String(describing: error)
        attempts.append(TypeTextRouteAttempt(
            route: "exact_window_paste_fg",
            targetResolution: "resolved",
            dispatchOutcome: commandStarted
                ? "dispatch_indeterminate"
                : "not_dispatched",
            observedEffect: commandStarted ? .indeterminate : .refused,
            verificationMethod: "pasteboard_transaction",
            fallbackReason: detail
        ))
        return TypeTextOutcome(
            detail: detail,
            path: "exact_window_paste_fg",
            effect: commandStarted ? .indeterminate : .refused,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: commandStarted ? nil : 0,
            dispatched: commandStarted,
            retryable: false,
            verificationMethod: "pasteboard_transaction",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }

    let restorationDetail = restoration == .restored
        ? nil
        : "pasteboard_\(restoration.rawValue)"
    let progress = expectation.map {
        awaitTypeTextProgress(
            element: element,
            expectation: $0,
            timeout: 0.750,
            requireFocusedIdentity: false,
            processIdentifier: snapshot.app.pid,
            windowID: windowID
        )
    }
    let verificationMethod = expectation == nil
        ? "trusted_expectation_unavailable"
        : "exact_expected_value"

    switch progress {
    case .some(.complete):
        attempts.append(TypeTextRouteAttempt(
            route: "exact_window_paste_fg",
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .confirmed,
            verificationMethod: verificationMethod,
            fallbackReason: restorationDetail
        ))
        return TypeTextOutcome(
            detail: "Inserted literal newline or tab text with guarded paste and confirmed the exact expected value",
            path: "exact_window_paste_fg",
            effect: .confirmed,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: text.count,
            dispatched: true,
            retryable: false,
            verificationMethod: verificationMethod,
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: true)
        )
    case .some(.partial(let delivered)):
        attempts.append(TypeTextRouteAttempt(
            route: "exact_window_paste_fg",
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .partial,
            verificationMethod: "exact_expected_prefix",
            fallbackReason: restorationDetail
        ))
        return TypeTextOutcome(
            detail: "Guarded paste produced an exact requested-prefix replacement of \(delivered) grapheme(s)",
            path: "exact_window_paste_fg",
            effect: .partial,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: delivered,
            dispatched: true,
            retryable: true,
            verificationMethod: "exact_expected_prefix",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    case .some(.unchanged), .some(.unverifiable), .none:
        attempts.append(TypeTextRouteAttempt(
            route: "exact_window_paste_fg",
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .indeterminate,
            verificationMethod: verificationMethod,
            fallbackReason: restorationDetail
        ))
        return TypeTextOutcome(
            detail: "Dispatched a guarded literal paste without Return or Tab key events, but exact readback was unavailable",
            path: "exact_window_paste_fg",
            effect: .indeterminate,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: nil,
            dispatched: true,
            retryable: false,
            verificationMethod: verificationMethod,
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }
}

private func performKeyboardTypeText(
    _ text: String,
    snapshot: AppSnapshot,
    windowID: CGWindowID,
    target: TypeTextTarget,
    initialResolvedTarget: ResolvedTypeTextTarget,
    preparedPixelFocus: PreparedTypeTextPixelFocus?,
    route: TypeTextKeyboardRoute,
    deliveryMode: TextDeliveryMode,
    applicationPolicy: TypeTextApplicationKeyboardPolicy,
    delayMilliseconds: Int,
    gateAlreadyHeld: Bool,
    priorAttempts: [TypeTextRouteAttempt],
    foregroundActivated: Bool,
    usesPhysicalScreenSharingRoute: Bool
) -> TypeTextOutcome {
    var attempts = priorAttempts
    var focusPreparationMayHaveMutated = false
    let resolved: ResolvedTypeTextTarget
    if let preparedPixelFocus {
        focusPreparationMayHaveMutated = true
        do {
            let element = try typeTextPixelFocus(
                preparedPixelFocus,
                snapshot: snapshot,
                gateAlreadyHeld: gateAlreadyHeld
            )
            attempts.append(TypeTextRouteAttempt(
                route: "pixel_focus",
                targetResolution: element != nil
                    ? "resolved"
                    : (preparedPixelFocus.target.element == nil
                        ? "coordinate_only"
                        : "element_click_unconfirmed"),
                dispatchOutcome: "dispatched",
                observedEffect: .confirmed,
                verificationMethod: element == nil
                    ? "snapshot_bound_exact_window_click"
                    : "exact_focused_element",
                fallbackReason: nil
            ))
            if let element {
                resolved = resolvedTypeTextTarget(element)
            } else if preparedPixelFocus.target.element != nil {
                resolved = preparedPixelFocus.target
            } else {
                resolved = ResolvedTypeTextTarget(
                    element: nil,
                    surface: preparedPixelFocus.target.surface,
                    secure: preparedPixelFocus.target.secure,
                    acceptsKeyboardText: true
                )
            }
        } catch {
            let reason = (error as? LocalizedError)?.errorDescription
                ?? String(describing: error)
            attempts.append(TypeTextRouteAttempt(
                route: "pixel_focus",
                targetResolution: "resolved",
                dispatchOutcome: "indeterminate",
                observedEffect: .indeterminate,
                verificationMethod: "snapshot_bound_exact_window_click",
                fallbackReason: reason
            ))
            return typeTextIndeterminateAfterFocus(
                "Pixel focus could not be completed: \(reason)",
                requestedCharacters: text.count,
                attempts: attempts,
                foregroundActivated: foregroundActivated,
                surface: initialResolvedTarget.surface
            )
        }
    } else {
        switch target {
        case .coordinates:
            return typeTextRefusal(
                "The snapshot-bound pixel target was not prepared.",
                requestedCharacters: text.count,
                target: target,
                attempts: attempts,
                surface: initialResolvedTarget.surface
            )
        case .implicitFocused, .element:
            guard let element = initialResolvedTarget.element else {
                if usesPhysicalScreenSharingRoute {
                    attempts.append(TypeTextRouteAttempt(
                        route: "element_focus",
                        targetResolution: "not_required",
                        dispatchOutcome: "not_required",
                        observedEffect: .confirmed,
                        verificationMethod: "screen_sharing_physical_hid",
                        fallbackReason: nil
                    ))
                    resolved = initialResolvedTarget
                    break
                }
                return typeTextRefusal(
                    "The requested exact window has no live focused text target.",
                    requestedCharacters: text.count,
                    target: target,
                    attempts: attempts,
                    surface: initialResolvedTarget.surface
                )
            }
            let alreadyFocused = typeTextFocusedElementMatches(
                element,
                processIdentifier: snapshot.app.pid,
                windowID: windowID
            )
            if !alreadyFocused {
                focusPreparationMayHaveMutated = true
                guard typeTextFocusAndConfirm(
                    element,
                    processIdentifier: snapshot.app.pid,
                    windowID: windowID
                ) else {
                    attempts.append(TypeTextRouteAttempt(
                        route: "element_focus",
                        targetResolution: "resolved",
                        dispatchOutcome: "indeterminate",
                        observedEffect: .indeterminate,
                        verificationMethod: "exact_focused_element",
                        fallbackReason: "focus_not_confirmed"
                    ))
                    return typeTextIndeterminateAfterFocus(
                        "The exact text element could not be focused and confirmed; no text was posted.",
                        requestedCharacters: text.count,
                        attempts: attempts,
                        foregroundActivated: foregroundActivated,
                        surface: initialResolvedTarget.surface
                    )
                }
            }
            attempts.append(TypeTextRouteAttempt(
                route: "element_focus",
                targetResolution: "resolved",
                dispatchOutcome: alreadyFocused ? "not_required" : "focused",
                observedEffect: .confirmed,
                verificationMethod: "exact_focused_element",
                fallbackReason: nil
            ))
            resolved = resolvedTypeTextTarget(element)
            guard typeTextAllowsAddressedTarget(
                explicitlyAddressed: explicitlyAddressesElement(target),
                reportsTextInputRole: resolved.acceptsKeyboardText,
                physicalScreenSharing: usesPhysicalScreenSharingRoute
            ) else {
                if focusPreparationMayHaveMutated {
                    attempts.append(TypeTextRouteAttempt(
                        route: "target_revalidation",
                        targetResolution: "stale",
                        dispatchOutcome: "not_dispatched",
                        observedEffect: .indeterminate,
                        verificationMethod: "live_text_role",
                        fallbackReason: "not_text_input"
                    ))
                    return typeTextIndeterminateAfterFocus(
                        "The focused element stopped being a text-input control; no text was posted.",
                        requestedCharacters: text.count,
                        attempts: attempts,
                        foregroundActivated: foregroundActivated,
                        surface: resolved.surface
                    )
                }
                return typeTextRefusal(
                    "The requested live element is not a text-input control.",
                    requestedCharacters: text.count,
                    target: target,
                    attempts: attempts,
                    surface: resolved.surface
                )
            }
        }
    }

    let currentFacts = ExactWindowAXTarget.typeTextWindowFacts(
        processIdentifier: snapshot.app.pid,
        windowID: windowID
    )
    guard typeTextKeyboardRouteStillValid(
        route,
        facts: currentFacts,
        deliveryMode: deliveryMode,
        applicationPolicy: applicationPolicy
    ) else {
        let detail = "The exact target's foreground, focus, or routing facts changed before text dispatch."
        attempts.append(TypeTextRouteAttempt(
            route: "keyboard_route_revalidation",
            targetResolution: target.description,
            dispatchOutcome: "not_dispatched",
            observedEffect: focusPreparationMayHaveMutated
                ? .indeterminate
                : .refused,
            verificationMethod: "fresh_window_facts",
            fallbackReason: "route_facts_changed"
        ))
        if focusPreparationMayHaveMutated {
            return typeTextIndeterminateAfterFocus(
                detail + " No text was posted.",
                requestedCharacters: text.count,
                attempts: attempts,
                foregroundActivated: foregroundActivated,
                surface: resolved.surface
            )
        }
        return typeTextRefusal(
            detail,
            requestedCharacters: text.count,
            target: target,
            attempts: attempts,
            surface: resolved.surface
        )
    }

    let expectation: TypeTextInsertionExpectation?
    if resolved.surface == .native,
       !resolved.secure,
       let before = resolved.element.flatMap(typeTextStringValue),
       let selection = resolved.element.flatMap(typeTextSelectedRange)
    {
        expectation = TypeTextInsertionExpectation(
            before: before,
            requested: text,
            selectionRange: selection
        )
    } else {
        expectation = nil
    }

    let path: String
    let routedWindowID: CGWindowID?
    if usesPhysicalScreenSharingRoute {
        path = "physical_hid_fg"
        routedWindowID = nil
    } else {
        switch route {
        case .process:
            path = deliveryMode == .foreground
                ? "pid_key_events_fg"
                : "pid_key_events"
            routedWindowID = nil
        case .exactWindow:
            path = deliveryMode == .foreground
                ? "exact_window_key_events_fg"
                : "exact_window_key_events"
            routedWindowID = windowID
        case .refused(let reason):
            return typeTextRefusal(
                reason,
                requestedCharacters: text.count,
                target: target,
                attempts: attempts,
                surface: resolved.surface
            )
        }
    }

    do {
        if usesPhysicalScreenSharingRoute {
            _ = try InputSimulation.typeTextPhysicalUSKeyboardGlobal(
                text,
                delayMilliseconds: delayMilliseconds
            )
        } else {
            _ = try InputSimulation.typeText(
                text,
                pid: snapshot.app.pid,
                windowID: routedWindowID,
                batchUnicodePayload: resolved.surface == .native,
                delayMilliseconds: delayMilliseconds,
                gateAlreadyHeld: gateAlreadyHeld
            )
        }
    } catch let error as TextSynthesisDispatchError {
        var effect: TypeTextEffect = error.mutationMayHaveOccurred
            ? .indeterminate
            : .failed
        var deliveredCharacters: Int?
        var retryable = false
        var verificationMethod = "none"
        if error.mutationMayHaveOccurred,
           resolved.surface == .native,
           let element = resolved.element,
           let expectation
        {
            switch awaitTypeTextProgress(
                element: element,
                expectation: expectation,
                timeout: 0.500,
                requireFocusedIdentity: true,
                processIdentifier: snapshot.app.pid,
                windowID: windowID
            ) {
            case .complete:
                effect = .confirmed
                deliveredCharacters = text.count
                verificationMethod = "exact_expected_value"
            case .partial(let delivered):
                effect = .partial
                deliveredCharacters = delivered
                retryable = true
                verificationMethod = "exact_expected_prefix"
            case .unchanged, .unverifiable:
                break
            }
        }
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: error.mutationMayHaveOccurred
                ? "interrupted"
                : "not_dispatched",
            observedEffect: effect,
            verificationMethod: verificationMethod,
            fallbackReason: error.underlyingDescription
        ))
        let detail: String
        switch effect {
        case .confirmed:
            detail = "Text synthesis was interrupted after dispatch, but the exact expected value was confirmed"
        case .partial:
            detail = "Text synthesis was interrupted after dispatch; trusted readback confirmed an exact requested prefix"
        case .indeterminate:
            detail = "Text synthesis stopped after \(error.dispatchedGraphemes) complete grapheme(s); refresh state before deciding what remains"
        case .failed:
            detail = "Text synthesis failed before any event was posted"
        case .unverifiable, .refused:
            preconditionFailure("Unexpected interrupted synthesis effect")
        }
        return TypeTextOutcome(
            detail: detail,
            path: path,
            effect: effect,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: deliveredCharacters,
            dispatched: error.mutationMayHaveOccurred,
            retryable: retryable,
            verificationMethod: verificationMethod,
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: effect == .confirmed)
        )
    } catch {
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: "failed",
            observedEffect: .failed,
            verificationMethod: "none",
            fallbackReason: String(describing: error)
        ))
        return TypeTextOutcome(
            detail: "Text synthesis failed before any event was posted",
            path: path,
            effect: .failed,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: nil,
            dispatched: false,
            retryable: false,
            verificationMethod: "none",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }

    guard resolved.surface == .native,
          let element = resolved.element,
          let expectation
    else {
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .unverifiable,
            verificationMethod: resolved.surface == .web
                ? "web_readback_untrusted"
                : "none",
            fallbackReason: nil
        ))
        return TypeTextOutcome(
            detail: "Dispatched paced text events; the target surface has no trusted independent readback",
            path: path,
            effect: .unverifiable,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: nil,
            dispatched: true,
            retryable: false,
            verificationMethod: resolved.surface == .web
                ? "web_readback_untrusted"
                : "none",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }

    let progress = awaitTypeTextProgress(
        element: element,
        expectation: expectation,
        timeout: 2,
        requireFocusedIdentity: true,
        processIdentifier: snapshot.app.pid,
        windowID: windowID
    )
    switch progress {
    case .complete:
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .confirmed,
            verificationMethod: "exact_expected_value",
            fallbackReason: nil
        ))
        return TypeTextOutcome(
            detail: "Inserted paced text events and confirmed the exact expected value",
            path: path,
            effect: .confirmed,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: text.count,
            dispatched: true,
            retryable: false,
            verificationMethod: "exact_expected_value",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: true)
        )
    case .partial(let delivered):
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .partial,
            verificationMethod: "exact_expected_prefix",
            fallbackReason: nil
        ))
        return TypeTextOutcome(
            detail: "Observed an exact requested-prefix replacement of \(delivered) grapheme(s)",
            path: path,
            effect: .partial,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: delivered,
            dispatched: true,
            retryable: true,
            verificationMethod: "exact_expected_prefix",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    case .unchanged, .unverifiable:
        attempts.append(TypeTextRouteAttempt(
            route: path,
            targetResolution: "resolved",
            dispatchOutcome: "dispatched",
            observedEffect: .unverifiable,
            verificationMethod: "exact_expected_value",
            fallbackReason: nil
        ))
        return TypeTextOutcome(
            detail: "Dispatched paced text events, but the exact expected value was not observed",
            path: path,
            effect: .unverifiable,
            surface: resolved.surface,
            requestedCharacters: text.count,
            deliveredCharacters: nil,
            dispatched: true,
            retryable: false,
            verificationMethod: "exact_expected_value",
            routeAttempts: attempts,
            foregroundActivated: foregroundActivated,
            restorationStatus: .notRequired,
            legacyPath: .keyboard(verified: false)
        )
    }
}

private func resolveInitialTypeTextTarget(
    _ target: TypeTextTarget,
    snapshot: AppSnapshot,
    windowID: CGWindowID
) -> ResolvedTypeTextTarget {
    switch target {
    case .coordinates:
        return ResolvedTypeTextTarget(
            element: nil,
            surface: .unknown,
            secure: false,
            acceptsKeyboardText: false
        )
    case .implicitFocused:
        guard let element = ExactWindowAXTarget.focusedElement(
            processIdentifier: snapshot.app.pid,
            windowID: windowID
        ) else {
            return ResolvedTypeTextTarget(
                element: nil,
                surface: .unknown,
                secure: false,
                acceptsKeyboardText: false
            )
        }
        return resolvedTypeTextTarget(element)
    case .element(let element, _):
        var elementPID: pid_t = 0
        guard AXUIElementGetPid(element, &elementPID) == .success,
              elementPID == snapshot.app.pid,
              ExactWindowAXTarget.windowID(of: element) == windowID
        else {
            return ResolvedTypeTextTarget(
                element: nil,
                surface: .unknown,
                secure: false,
                acceptsKeyboardText: false
            )
        }
        return resolvedTypeTextTarget(element)
    }
}

private func resolvedTypeTextTarget(
    _ element: AXUIElement
) -> ResolvedTypeTextTarget {
    ResolvedTypeTextTarget(
        element: element,
        surface: typeTextSurface(of: element),
        secure: typeTextElementIsSecure(element),
        acceptsKeyboardText: typeTextElementAcceptsKeyboardText(element)
    )
}

private func typeTextElementIsSecure(_ element: AXUIElement) -> Bool {
    typeTextStringAttribute(
        element,
        attribute: kAXSubroleAttribute as String
    ) == kAXSecureTextFieldSubrole as String
}

private func typeTextElementAcceptsKeyboardText(
    _ element: AXUIElement
) -> Bool {
    typeTextRoleAcceptsKeyboardText(typeTextStringAttribute(
        element,
        attribute: kAXRoleAttribute as String
    ))
}

private func typeTextRoleAcceptsKeyboardText(_ role: String?) -> Bool {
    return role == kAXTextFieldRole as String
        || role == kAXTextAreaRole as String
        || role == kAXComboBoxRole as String
}

private func selectedTextCapability(
    _ element: AXUIElement
) -> SelectedTextCapability {
    var settable = DarwinBoolean(false)
    let result = AXUIElementIsAttributeSettable(
        element,
        kAXSelectedTextAttribute as CFString,
        &settable
    )
    if result == .success {
        return settable.boolValue ? .settable : .unsupported
    }
    if result == .attributeUnsupported {
        return .unsupported
    }
    return .failed(result)
}

private func typeTextSurface(
    of element: AXUIElement
) -> TypeTextSurface {
    var current = element
    for _ in 0..<ExactWindowAXTarget.maximumAncestryDepth {
        guard let role = typeTextStringAttribute(
            current,
            attribute: kAXRoleAttribute as String
        ) else {
            return .unknown
        }
        if role == "AXWebArea" {
            return .web
        }
        if role == kAXWindowRole as String || role == "AXSheet" {
            return .native
        }
        if role == kAXApplicationRole as String {
            return .native
        }
        guard let parent = typeTextElementAttribute(
            current,
            attribute: kAXParentAttribute as String
        ) else {
            return .unknown
        }
        current = parent
    }
    return .unknown
}

private func typeTextStringValue(
    _ element: AXUIElement
) -> String? {
    typeTextStringAttribute(
        element,
        attribute: kAXValueAttribute as String
    )
}

private func typeTextStringAttribute(
    _ element: AXUIElement,
    attribute: String
) -> String? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(
        element,
        attribute as CFString,
        &value
    ) == .success,
        let value,
        CFGetTypeID(value) == CFStringGetTypeID()
    else {
        return nil
    }
    return value as? String
}

private func typeTextElementAttribute(
    _ element: AXUIElement,
    attribute: String
) -> AXUIElement? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(
        element,
        attribute as CFString,
        &value
    ) == .success,
        let value,
        CFGetTypeID(value) == AXUIElementGetTypeID()
    else {
        return nil
    }
    return (value as! AXUIElement)
}

private func typeTextSelectedRange(
    _ element: AXUIElement
) -> CFRange? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(
        element,
        kAXSelectedTextRangeAttribute as CFString,
        &value
    ) == .success,
        let value,
        CFGetTypeID(value) == AXValueGetTypeID()
    else {
        return nil
    }
    let axValue = value as! AXValue
    guard AXValueGetType(axValue) == .cfRange else {
        return nil
    }
    var range = CFRange()
    guard AXValueGetValue(axValue, .cfRange, &range) else {
        return nil
    }
    return range
}

private func typeTextFocusedElementMatches(
    _ element: AXUIElement,
    processIdentifier: pid_t,
    windowID: CGWindowID
) -> Bool {
    guard let focused = ExactWindowAXTarget.focusedElement(
        processIdentifier: processIdentifier,
        windowID: windowID
    ) else {
        return false
    }
    return CFEqual(focused, element)
}

private func typeTextFocusAndConfirm(
    _ element: AXUIElement,
    processIdentifier: pid_t,
    windowID: CGWindowID
) -> Bool {
    let result = AXUIElementSetAttributeValue(
        element,
        kAXFocusedAttribute as CFString,
        kCFBooleanTrue
    )
    guard result == .success else {
        return false
    }
    let deadline = ProcessInfo.processInfo.systemUptime + 0.400
    repeat {
        if Task.isCancelled {
            return false
        }
        if typeTextFocusedElementMatches(
            element,
            processIdentifier: processIdentifier,
            windowID: windowID
        ) {
            return true
        }
        guard ProcessInfo.processInfo.systemUptime < deadline else {
            return false
        }
        Thread.sleep(forTimeInterval: 0.010)
    } while true
}

private func prepareTypeTextPixelFocus(
    _ point: CGPoint,
    snapshot: AppSnapshot
) throws -> PreparedTypeTextPixelFocus {
    try requireRoutedPointerCapability(
        SkyLightEventPoster.routedPointerCapability
    )
    guard let screenshotPixelSize = snapshot.screenshotPixelSize
        ?? snapshot.screenshotPNGData.flatMap(pngPixelSize)
    else {
        throw ComputerUseError.stateUnavailable(
            "The cached snapshot has no screenshot dimensions for pixel focus."
        )
    }
    let liveFrame = try validateLiveScreenshotWindowFrame(
        snapshot: snapshot,
        screenshotPixelSize: screenshotPixelSize
    )
    let resolved = try resolveScreenshotPoint(
        point,
        screenshotPixelSize: screenshotPixelSize,
        windowBounds: liveFrame.coordinateBounds,
        actionDescription: "type_text pixel focus",
        coordinateDescription: "Pixel focus",
        inputWindowBounds: liveFrame.liveBounds
    )
    let targetRecord = snapshot.elements.values
        .filter { record in
            guard record.enabled != false,
                  typeTextRoleAcceptsKeyboardText(record.role),
                  let frame = record.localFrame,
                  frame.width > 0,
                  frame.height > 0,
                  frame.contains(resolved.windowLocalPoint),
                  let element = record.element
            else {
                return false
            }
            var elementPID: pid_t = 0
            return AXUIElementGetPid(element, &elementPID) == .success
                && elementPID == snapshot.app.pid
                && snapshot.targetWindowID.flatMap {
                    ExactWindowAXTarget.windowID(of: element) == $0
                } == true
                && typeTextElementAcceptsKeyboardText(element)
        }
        .sorted { lhs, rhs in
            let lhsDepth = lhs.depth ?? -1
            let rhsDepth = rhs.depth ?? -1
            if lhsDepth != rhsDepth {
                return lhsDepth > rhsDepth
            }
            let lhsArea = lhs.localFrame.map { $0.width * $0.height }
                ?? .greatestFiniteMagnitude
            let rhsArea = rhs.localFrame.map { $0.width * $0.height }
                ?? .greatestFiniteMagnitude
            if lhsArea != rhsArea {
                return lhsArea < rhsArea
            }
            return lhs.index < rhs.index
        }
        .first
    let intersectsKnownNonTextAction = targetRecord == nil
        && snapshot.coordinateNodes.contains { node in
            guard node.enabled != false,
                  node.supportsPrimaryAction,
                  let frame = node.localFrame,
                  frame.width > 0,
                  frame.height > 0
            else {
                return false
            }
            return frame.contains(resolved.windowLocalPoint)
        }
    guard !intersectsKnownNonTextAction else {
        throw ComputerUseError.invalidArguments(
            "The type_text coordinate intersects a snapshot AX non-text action target."
        )
    }
    if let targetElement = targetRecord?.element {
        guard typeTextElementContainsPoint(
            targetElement,
            windowBounds: liveFrame.liveBounds,
            windowLocalPoint: resolved.windowLocalPoint
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The snapshot-bound pixel text target moved or became unreadable. Run `get_app_state` again."
            )
        }
    }
    return PreparedTypeTextPixelFocus(
        point: resolved,
        windowBounds: liveFrame.liveBounds,
        target: targetRecord?.element.map(resolvedTypeTextTarget) ??
            ResolvedTypeTextTarget(
                element: nil,
                surface: .unknown,
                secure: false,
                acceptsKeyboardText: true
            )
    )
}

private func prepareTypeTextElementPixelFocus(
    _ target: ResolvedTypeTextTarget,
    snapshot: AppSnapshot
) throws -> PreparedTypeTextPixelFocus {
    try requireRoutedPointerCapability(
        SkyLightEventPoster.routedPointerCapability
    )
    guard let element = target.element else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot-bound web text element is no longer available."
        )
    }
    let liveWindow = try validateLiveTargetWindow(snapshot: snapshot)
    guard let frame = resolveLocalFrame(
        of: element,
        windowBounds: liveWindow.bounds
    ),
        frame.origin.x.isFinite,
        frame.origin.y.isFinite,
        frame.width.isFinite,
        frame.height.isFinite,
        frame.width > 0,
        frame.height > 0
    else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot-bound web text element has no current clickable frame. Run `get_app_state` again."
        )
    }
    let localPoint = CGPoint(x: frame.midX, y: frame.midY)
    let localBounds = CGRect(origin: .zero, size: liveWindow.bounds.size)
    guard localBounds.contains(localPoint) else {
        throw ComputerUseError.stateUnavailable(
            "The snapshot-bound web text element moved outside the exact window. Run `get_app_state` again."
        )
    }
    return PreparedTypeTextPixelFocus(
        point: ResolvedScreenshotPoint(
            windowLocalPoint: localPoint,
            screenPoint: windowPointToGlobalPoint(
                localPoint,
                windowBounds: liveWindow.bounds
            )
        ),
        windowBounds: liveWindow.bounds,
        target: target
    )
}

private func typeTextPixelFocus(
    _ prepared: PreparedTypeTextPixelFocus,
    snapshot: AppSnapshot,
    gateAlreadyHeld: Bool
) throws -> AXUIElement? {
    guard let windowID = snapshot.targetWindowID else {
        throw ComputerUseError.stateUnavailable(
            "Pixel focus requires an exact target window."
        )
    }
    let targetElement = prepared.target.element
    if let targetElement {
        var targetPID: pid_t = 0
        guard AXUIElementGetPid(targetElement, &targetPID) == .success,
              targetPID == snapshot.app.pid,
              ExactWindowAXTarget.windowID(of: targetElement) == windowID,
              typeTextElementContainsPoint(
                  targetElement,
                  windowBounds: prepared.windowBounds,
                  windowLocalPoint: prepared.point.windowLocalPoint
              )
        else {
            throw ComputerUseError.stateUnavailable(
                "The snapshot-bound pixel text target became stale before focus."
            )
        }
    }
    try InputSimulation.clickRouted(
        at: prepared.point.screenPoint,
        windowLocalPoint: prepared.point.windowLocalPoint,
        windowBounds: prepared.windowBounds,
        windowID: windowID,
        pid: snapshot.app.pid,
        button: .left,
        clickCount: 1,
        gateAlreadyHeld: gateAlreadyHeld
    )

    let deadline = ProcessInfo.processInfo.systemUptime + 0.500
    var observedConflictingTextFocus = false
    repeat {
        if Task.isCancelled {
            throw CancellationError()
        }
        if let focused = ExactWindowAXTarget.focusedElement(
            processIdentifier: snapshot.app.pid,
            windowID: windowID
        ) {
            if let targetElement {
                if CFEqual(focused, targetElement)
                    || (typeTextElementAcceptsKeyboardText(focused)
                        && typeTextElementContainsPoint(
                            focused,
                            windowBounds: prepared.windowBounds,
                            windowLocalPoint: prepared.point.windowLocalPoint
                        ))
                {
                    return focused
                }
                guard prepared.target.surface != .native else {
                    throw ComputerUseError.stateUnavailable(
                        "Pixel focus reached a different accessibility element; no text was posted."
                    )
                }
                // Web renderers can publish an AXWebArea or another non-text
                // proxy as the focused element even when the clicked DOM input
                // owns keyboard focus. That is inconclusive, not evidence that
                // text would reach a different field. Fail closed only when AX
                // positively identifies another text-input destination.
                if typeTextElementAcceptsKeyboardText(focused) {
                    observedConflictingTextFocus = true
                }
            } else {
                return focused
            }
        }
        guard ProcessInfo.processInfo.systemUptime < deadline else {
            guard prepared.target.surface != .native,
                  !observedConflictingTextFocus
            else {
                throw ComputerUseError.stateUnavailable(
                    "Pixel focus could not confirm the intended text element; no text was posted."
                )
            }
            return nil
        }
        Thread.sleep(forTimeInterval: 0.010)
    } while true
}

private func typeTextElementContainsPoint(
    _ element: AXUIElement,
    windowBounds: CGRect,
    windowLocalPoint: CGPoint
) -> Bool {
    guard let frame = resolveLocalFrame(
        of: element,
        windowBounds: windowBounds
    ),
        frame.origin.x.isFinite,
        frame.origin.y.isFinite,
        frame.width.isFinite,
        frame.height.isFinite,
        frame.width > 0,
        frame.height > 0
    else {
        return false
    }
    return frame.contains(windowLocalPoint)
}

private func awaitTypeTextProgress(
    element: AXUIElement,
    expectation: TypeTextInsertionExpectation,
    timeout: TimeInterval,
    requireFocusedIdentity: Bool,
    processIdentifier: pid_t?,
    windowID: CGWindowID?
) -> TypedProgress {
    let deadline = ProcessInfo.processInfo.systemUptime + timeout
    repeat {
        if let processIdentifier, let windowID {
            var elementPID: pid_t = 0
            guard AXUIElementGetPid(element, &elementPID) == .success,
                  elementPID == processIdentifier,
                  ExactWindowAXTarget.windowID(of: element) == windowID,
                  typeTextSurface(of: element) == .native,
                  !typeTextElementIsSecure(element)
            else {
                return .unverifiable
            }
            if requireFocusedIdentity,
               !typeTextFocusedElementMatches(
                   element,
                   processIdentifier: processIdentifier,
                   windowID: windowID
               )
            {
                return .unverifiable
            }
        }
        let current = expectation.progress(after: typeTextStringValue(element))
        switch current {
        case .complete:
            return .complete
        case .partial, .unchanged, .unverifiable:
            break
        }
        if Task.isCancelled {
            return current
        }
        guard ProcessInfo.processInfo.systemUptime < deadline else {
            return current
        }
        Thread.sleep(forTimeInterval: 0.010)
    } while true
}

private func typeTextRefusal(
    _ reason: String,
    requestedCharacters: Int,
    target: TypeTextTarget,
    attempts: [TypeTextRouteAttempt] = [],
    surface: TypeTextSurface = .unknown
) -> TypeTextOutcome {
    TypeTextOutcome(
        detail: reason,
        path: "policy",
        effect: .refused,
        surface: surface,
        requestedCharacters: requestedCharacters,
        deliveredCharacters: 0,
        dispatched: false,
        retryable: false,
        verificationMethod: "preflight",
        routeAttempts: attempts + [TypeTextRouteAttempt(
            route: "policy",
            targetResolution: target.description,
            dispatchOutcome: "not_dispatched",
            observedEffect: .refused,
            verificationMethod: "preflight",
            fallbackReason: reason
        )],
        foregroundActivated: false,
        restorationStatus: .notRequired,
        legacyPath: .keyboard(verified: false)
    )
}

private func emptyTypeTextOutcome() -> TypeTextOutcome {
    TypeTextOutcome(
        detail: "No text was requested; no mutation was dispatched",
        path: "noop",
        effect: .confirmed,
        surface: .unknown,
        requestedCharacters: 0,
        deliveredCharacters: 0,
        dispatched: false,
        retryable: false,
        verificationMethod: "empty_request",
        routeAttempts: [],
        foregroundActivated: false,
        restorationStatus: .notRequired,
        legacyPath: .keyboard(verified: true)
    )
}

private func typeTextIndeterminateAfterFocus(
    _ detail: String,
    requestedCharacters: Int,
    attempts: [TypeTextRouteAttempt],
    foregroundActivated: Bool,
    surface: TypeTextSurface = .unknown
) -> TypeTextOutcome {
    TypeTextOutcome(
        detail: detail,
        path: "focus_preparation",
        effect: .indeterminate,
        surface: surface,
        requestedCharacters: requestedCharacters,
        deliveredCharacters: nil,
        dispatched: true,
        retryable: false,
        verificationMethod: "exact_focused_element",
        routeAttempts: attempts,
        foregroundActivated: foregroundActivated,
        restorationStatus: .notRequired,
        legacyPath: .keyboard(verified: false)
    )
}

private func outcomeWithRestoration(
    _ outcome: TypeTextOutcome,
    restorationStatus: ForegroundRestorationStatus,
    foregroundActivated: Bool
) -> TypeTextOutcome {
    TypeTextOutcome(
        detail: restorationStatus == .failed
            ? outcome.detail + "; exact foreground restoration failed"
            : outcome.detail,
        path: outcome.path,
        effect: outcome.effect,
        surface: outcome.surface,
        requestedCharacters: outcome.requestedCharacters,
        deliveredCharacters: outcome.deliveredCharacters,
        dispatched: outcome.dispatched,
        retryable: outcome.retryable && restorationStatus != .failed,
        verificationMethod: outcome.verificationMethod,
        routeAttempts: outcome.routeAttempts + [TypeTextRouteAttempt(
            route: "foreground_restoration",
            targetResolution: "prior_exact_window",
            dispatchOutcome: restorationStatus.rawValue,
            observedEffect: restorationStatus == .failed
                ? .failed
                : .confirmed,
            verificationMethod: restorationStatus == .notRequired
                ? "not_required"
                : "actual_front_process_and_exact_focused_window",
            fallbackReason: restorationStatus == .failed
                ? "exact_restoration_failed"
                : nil
        )],
        foregroundActivated: foregroundActivated,
        restorationStatus: restorationStatus,
        legacyPath: outcome.legacyPath
    )
}

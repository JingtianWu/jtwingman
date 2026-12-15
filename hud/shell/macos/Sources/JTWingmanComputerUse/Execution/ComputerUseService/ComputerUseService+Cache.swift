import Foundation

struct ComputerUseActionOutcome {
    let detail: String
    let resultSuffix: String
    let structuredContent: [String: ToolResultStructuredValue]
    let isError: Bool

    init(
        detail: String,
        resultSuffix: String = "",
        structuredContent: [String: ToolResultStructuredValue],
        isError: Bool = false
    ) {
        self.detail = detail
        self.resultSuffix = resultSuffix
        var evidence = structuredContent
        evidence["dispatched"] = evidence["dispatched"] ?? .bool(true)
        if evidence["route_attempts"] == nil,
           let route = evidence["route"] ?? evidence["path"]
        {
            let dispatched = evidence["dispatched"] == .bool(true)
            let verified = evidence["verified"] ?? .bool(false)
            var attempt: [String: ToolResultStructuredValue] = [
                "route": route,
                "target_resolution": .string("resolved"),
                "dispatch_outcome": .string(
                    dispatched ? "dispatched" : "not_dispatched"
                ),
                "observed_effect": evidence["effect"]
                    ?? .string("unknown"),
                "verified": verified,
                "verification_method": evidence["verification_method"]
                    ?? .string(verified == .bool(true)
                        ? "structured_readback"
                        : "none"),
                "fallback_reason": .null,
            ]
            if case .object(let escalation)? = evidence["escalation"],
               let reason = escalation["reason"]
            {
                attempt["fallback_reason"] = reason
            }
            evidence["route_attempts"] = .array([.object(attempt)])
        }
        self.structuredContent = evidence
        self.isError = isError
    }
}

package struct ComputerUsePostActionObservationFailure: Error, Sendable {
    package let underlying: any Error
    package let structuredContent: [String: ToolResultStructuredValue]

    package init(underlying: any Error, structuredContent: [String: ToolResultStructuredValue]) {
        self.underlying = underlying
        self.structuredContent = structuredContent
    }
}

extension ComputerUseService {
    func observedAppStateResult(
        for query: String,
        showFullText: Bool = false,
        resultSuffix: String = ""
    ) throws -> ToolCallResult {
        guard observationResolutionPolicy
            == .resolveOrLaunchOnceThenPinProcess,
            let app = pinnedApplication(for: query)
        else {
            return snapshotResult(
                for: try refreshCachedSnapshot(
                    for: query,
                    showFullText: showFullText
                ),
                resultSuffix: resultSuffix
            )
        }

        do {
            let snapshot = try dependencies.buildSnapshot(app, showFullText)
            guard snapshot.app.pid == app.pid else {
                throw ComputerUseError.stateUnavailable(
                    "The observed application process changed from pid \(app.pid) to pid \(snapshot.app.pid)."
                )
            }
            return snapshotResult(
                for: cache(snapshot: snapshot, query: query),
                resultSuffix: resultSuffix
            )
        } catch let error as ComputerUseError {
            let lifecycleState: ComputerUseApplicationLifecycleState
            switch error {
            case .appNotFound:
                lifecycleState = .notRunning
            case .stateUnavailable where error
                .isNoUsableAccessibleWindowError:
                lifecycleState = .runningWithoutUsableWindow
            default:
                throw error
            }

            invalidateCachedSnapshot(for: query, app: app)
            return lifecycleStateResult(
                for: app,
                state: lifecycleState,
                resultSuffix: resultSuffix
            )
        }
    }

    func refreshCachedSnapshot(for query: String, showFullText: Bool = false) throws -> CachedSnapshot {
        let app = try dependencies.resolveOrLaunchApp(query)
        let snapshot = try buildSnapshotWhenAppStateIsReady(app, showFullText: showFullText)
        return cache(snapshot: snapshot, query: query)
    }

    private func buildSnapshotWhenAppStateIsReady(
        _ app: RunningAppDescriptor,
        showFullText: Bool
    ) throws -> AppSnapshot {
        let deadline = readinessNow().addingTimeInterval(appStateReadinessPolicy.timeout)

        while true {
            do {
                return try dependencies.buildSnapshot(app, showFullText)
            } catch let error as ComputerUseError where error.isNoUsableAccessibleWindowError {
                let now = readinessNow()
                guard now < deadline else {
                    throw ComputerUseError.stateUnavailable(
                        "Timed out after \(formatAppStateReadinessTimeout(appStateReadinessPolicy.timeout))s waiting for a usable accessible window for \(app.name) (pid \(app.pid)). Last error: \(error.description)"
                    )
                }

                let remaining = deadline.timeIntervalSince(now)
                readinessSleep(min(appStateReadinessPolicy.pollInterval, remaining))
            }
        }
    }

    func currentCachedSnapshot(for query: String) throws -> CachedSnapshot {
        let appKey = cacheKey(query)
        lock.lock()
        defer { lock.unlock() }

        guard let windowKey = windowKeyByAppKey[appKey],
              let cached = cacheByWindowKey[windowKey]
        else {
            throw ComputerUseError.stateUnavailable("No cached snapshot for app `\(query)`. Run `get_app_state` before calling an action.")
        }

        return cached
    }

    func performCachedActionAndRefresh(
        for query: String,
        route: String,
        action: (CachedSnapshot) throws -> String
    ) throws -> ToolCallResult {
        let cached = try currentCachedSnapshot(for: query)
        let resultSuffix = try action(cached)
        guard postActionObservationEnabled else {
            return actionCompletedResult(
                resultSuffix: resultSuffix,
                route: route
            )
        }

        let result: ToolCallResult
        do {
            result = try observedAppStateResult(
                for: query,
                resultSuffix: resultSuffix
            )
        } catch {
            throw postActionObservationError(
                error,
                structuredContent: dispatchEvidence(route: route)
            )
        }
        return addingDispatchEvidence(to: result, route: route)
    }

    func performPinnedActionAndRefresh(
        for query: String,
        observePostAction: Bool,
        route: String,
        action: (RunningAppDescriptor) throws -> String
    ) throws -> ToolCallResult {
        let app = try requiredPinnedApplication(for: query)

        let resultSuffix = try action(app)
        guard observePostAction else {
            return actionCompletedResult(
                resultSuffix: resultSuffix,
                route: route
            )
        }

        let result: ToolCallResult
        do {
            result = try observedAppStateResult(
                for: query,
                resultSuffix: resultSuffix
            )
        } catch {
            throw postActionObservationError(
                error,
                structuredContent: dispatchEvidence(route: route)
            )
        }
        return addingDispatchEvidence(to: result, route: route)
    }

    func performCachedActionAndRefreshWithOutcome(
        for query: String,
        closedStructuredContent: Bool = false,
        observePostAction: Bool,
        refreshOnError: Bool = false,
        action: (CachedSnapshot) throws -> ComputerUseActionOutcome
    ) throws -> ToolCallResult {
        let cached = try currentCachedSnapshot(for: query)
        let outcome = try action(cached)
        let actionText = outcome.detail + outcome.resultSuffix

        if outcome.isError, !refreshOnError || !observePostAction {
            return ToolCallResult(
                content: [.text(actionText)],
                structuredContent: outcome.structuredContent,
                isError: true
            )
        }

        guard observePostAction else {
            if closedStructuredContent {
                return ToolCallResult(
                    content: [.text(actionText)],
                    structuredContent: outcome.structuredContent
                )
            }

            var structuredContent = outcome.structuredContent
            structuredContent["post_action_observation"] = .bool(false)
            return ToolCallResult(
                content: [.text(actionText)],
                structuredContent: structuredContent
            )
        }

        let snapshot: ToolCallResult
        do {
            snapshot = try observedAppStateResult(
                for: query,
                resultSuffix: actionText.isEmpty ? "" : "\n\n\(actionText)"
            )
        } catch {
            throw postActionObservationError(
                error,
                structuredContent: outcome.structuredContent
            )
        }
        // Refreshing replaces the actionable snapshot in the cache. Keep its
        // identifiers visible alongside the action evidence so the caller can
        // address elements from the state it just received.
        var structuredContent = snapshot.structuredContent ?? [:]
        structuredContent.merge(outcome.structuredContent) { _, actionValue in actionValue }
        return ToolCallResult(
            content: snapshot.content,
            structuredContent: structuredContent,
            isError: outcome.isError || snapshot.isError
        )
    }

    private func actionCompletedResult(
        resultSuffix: String,
        route: String
    ) -> ToolCallResult {
        let text = resultSuffix.isEmpty
            ? "Action completed."
            : "Action completed.\(resultSuffix)"
        return addingDispatchEvidence(to: ToolCallResult(
            content: [.text(text)],
            structuredContent: [
                "post_action_observation": .bool(false),
            ]
        ), route: route)
    }

    private func addingDispatchEvidence(
        to result: ToolCallResult,
        route: String
    ) -> ToolCallResult {
        var structured = result.structuredContent ?? [:]
        structured.merge(dispatchEvidence(route: route)) {
            _, actionValue in actionValue
        }
        return ToolCallResult(
            content: result.content,
            structuredContent: structured,
            isError: result.isError
        )
    }

    private func dispatchEvidence(
        route: String
    ) -> [String: ToolResultStructuredValue] {
        [
            "dispatched": .bool(true),
            "effect": .string("unverifiable"),
            "verified": .bool(false),
            "verification_method": .string("none"),
            "route": .string(route),
            "route_attempts": .array([.object([
                "route": .string(route),
                "target_resolution": .string("resolved"),
                "dispatch_outcome": .string("dispatched"),
                "fallback_reason": .null,
                "observed_effect": .string("unverifiable"),
                "verified": .bool(false),
                "verification_method": .string("none"),
            ])]),
        ]
    }

    private func postActionObservationError(
        _ error: any Error,
        structuredContent: [String: ToolResultStructuredValue]
    ) -> any Error {
        guard preservesPostActionFailureEvidence else { return error }
        return ComputerUsePostActionObservationFailure(
            underlying: error,
            structuredContent: structuredContent
        )
    }

    func resolveElementHandle(_ value: String, in cached: CachedSnapshot) throws -> ElementRecord {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)

        if let index = cached.indexByHandle[trimmed] {
            return try record(at: index, in: cached, originalValue: value)
        }
        throw staleElementReferenceError(value)
    }

    func cache(snapshot: AppSnapshot, query: String) -> CachedSnapshot {
        let token = dependencies.makeSnapshotToken()
        let windowKey = SnapshotWindowKey(pid: snapshot.app.pid, targetWindowID: snapshot.targetWindowID)
        let appKeys = Self.cacheKeys(query: query, app: snapshot.app)
        let handlesByIndex = Dictionary(uniqueKeysWithValues: snapshot.elements.keys.map { index in
            (index, "\(token):\(index)")
        })
        let indexByHandle = Dictionary(uniqueKeysWithValues: handlesByIndex.map { index, handle in
            (handle, index)
        })
        let cached = CachedSnapshot(
            windowKey: windowKey,
            snapshot: snapshot,
            token: token,
            appKeys: appKeys,
            handlesByIndex: handlesByIndex,
            indexByHandle: indexByHandle
        )

        lock.lock()
        let supersededWindowKeys = cacheByWindowKey.compactMap { priorWindowKey, prior in
            if priorWindowKey == windowKey || !prior.appKeys.isDisjoint(with: appKeys) {
                return priorWindowKey
            }
            return nil
        }
        for supersededWindowKey in supersededWindowKeys {
            guard let superseded = cacheByWindowKey.removeValue(forKey: supersededWindowKey) else {
                continue
            }
            for key in superseded.appKeys where windowKeyByAppKey[key] == supersededWindowKey {
                windowKeyByAppKey.removeValue(forKey: key)
            }
        }
        cacheByWindowKey[windowKey] = cached
        for key in appKeys {
            windowKeyByAppKey[key] = windowKey
        }
        if observationResolutionPolicy
            == .resolveOrLaunchOnceThenPinProcess
        {
            for key in appKeys {
                pinnedAppByAppKey[key] = snapshot.app
            }
        }
        lock.unlock()

        return cached
    }

    private func pinnedApplication(
        for query: String
    ) -> RunningAppDescriptor? {
        lock.lock()
        defer { lock.unlock() }
        return pinnedAppByAppKey[cacheKey(query)]
    }

    func requiredPinnedApplication(
        for query: String
    ) throws -> RunningAppDescriptor {
        guard observationResolutionPolicy
            == .resolveOrLaunchOnceThenPinProcess,
            let app = pinnedApplication(for: query)
        else {
            throw ComputerUseError.stateUnavailable(
                "No pinned process for app `\(query)`. Run `get_app_state` before calling this action."
            )
        }
        return app
    }

    private func invalidateCachedSnapshot(
        for query: String,
        app: RunningAppDescriptor
    ) {
        let appKeys = Self.cacheKeys(query: query, app: app)
        lock.lock()
        let invalidatedWindowKeys = cacheByWindowKey.compactMap {
            windowKey, cached in
            cached.snapshot.app.pid == app.pid
                && !cached.appKeys.isDisjoint(with: appKeys)
                ? windowKey
                : nil
        }
        for windowKey in invalidatedWindowKeys {
            guard let cached = cacheByWindowKey.removeValue(
                forKey: windowKey
            ) else {
                continue
            }
            for key in cached.appKeys
            where windowKeyByAppKey[key] == windowKey
            {
                windowKeyByAppKey.removeValue(forKey: key)
            }
        }
        lock.unlock()
    }

    private static func cacheKeys(query: String, app: RunningAppDescriptor) -> Set<String> {
        Set([
            query.lowercased(),
            app.name.lowercased(),
            (app.bundleIdentifier ?? "").lowercased(),
        ].filter { !$0.isEmpty })
    }

    private func record(at index: Int, in cached: CachedSnapshot, originalValue: String) throws -> ElementRecord {
        guard cached.windowKey.pid == cached.snapshot.app.pid,
              cached.windowKey.targetWindowID == cached.snapshot.targetWindowID
        else {
            throw staleElementReferenceError(originalValue)
        }

        guard let record = cached.snapshot.elements[index] else {
            throw staleElementReferenceError(originalValue)
        }

        return record
    }

    private func staleElementReferenceError(_ value: String) -> ComputerUseError {
        .invalidArguments("Unknown or stale element_token `\(value)`. Run `get_app_state` again and use an element_token from the latest snapshot.")
    }
}

private func cacheKey(_ value: String) -> String {
    value.lowercased()
}

private func formatAppStateReadinessTimeout(_ timeout: TimeInterval) -> String {
    String(format: "%.1f", timeout)
}

private extension ComputerUseError {
    var isNoUsableAccessibleWindowError: Bool {
        guard case .stateUnavailable(let message) = self else {
            return false
        }

        return message.contains("No usable background-accessible window was found for pid")
    }
}

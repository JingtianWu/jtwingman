import CoreGraphics

extension ComputerUseService {
    public func listApps() -> ToolCallResult {
        ToolCallResult.text(
            dependencies.listCatalog()
                .map(\.renderedLine)
                .joined(separator: "\n")
        )
    }

    public func listAllApps() -> ToolCallResult {
        ToolCallResult.text(
            dependencies.listInstalledCatalog()
                .map(\.renderedLine)
                .joined(separator: "\n")
        )
    }

    public func installedApplications() -> [InstalledAppDescriptor] {
        dependencies.listInstalledCatalog().filter {
            !AppSafetyPolicy.isBlocked(
                bundleIdentifier: $0.bundleIdentifier
            )
        }
    }

    public func getAppState(app query: String, showFullText: Bool = false) throws -> ToolCallResult {
        try observedAppStateResult(
            for: query,
            showFullText: showFullText
        )
    }

    func lifecycleStateResult(
        for app: RunningAppDescriptor,
        state: ComputerUseApplicationLifecycleState,
        resultSuffix: String = ""
    ) -> ToolCallResult {
        let detail: String
        switch state {
        case .notRunning:
            detail = "The pinned application process is no longer running."
        case .runningWithoutUsableWindow:
            detail = "The pinned application process is running without a usable window."
        }
        let appReference = app.bundleIdentifier ?? app.name
        let text = """
        Computer Use state
        <app_state>
        App=\(appReference) (pid \(app.pid))
        lifecycle_state=\(state.rawValue)
        \(detail)
        </app_state>
        """ + resultSuffix
        return ToolCallResult(
            content: [.text(text)],
            structuredContent: [
                "app": .object(structuredApp(app)),
                "pid": .integer(Int64(app.pid)),
                "lifecycle_state": .string(state.rawValue),
                "element_count": .integer(0),
                "elements": .array([]),
                "screenshot_available": .bool(false),
            ]
        )
    }

    func snapshotResult(for cached: CachedSnapshot, resultSuffix: String = "") -> ToolCallResult {
        let treeMarkdown = ComputerUseStatePresentation.renderedText(for: cached.snapshot)
        let structured = structuredContent(for: cached, treeMarkdown: treeMarkdown)
        let diagnostics = ["screenshot_failure_reason", "degraded_reason"].compactMap { key -> String? in
            guard case .string(let value) = structured[key] else { return nil }
            return "\(key): \(value)"
        }
        let text = treeMarkdown + resultSuffix
            + (diagnostics.isEmpty ? "" : "\n" + diagnostics.joined(separator: "\n"))
        var content = [ToolResultContentItem.text(text)]
        if let screenshotPNGData = cached.snapshot.screenshotPNGData {
            content.append(.pngImage(screenshotPNGData))
        }
        return ToolCallResult(
            content: content,
            structuredContent: structured
        )
    }

    private func structuredContent(
        for cached: CachedSnapshot,
        treeMarkdown: String
    ) -> [String: ToolResultStructuredValue] {
        let snapshot = cached.snapshot
        let screenshotSize = snapshot.screenshotPixelSize
            ?? snapshot.screenshotPNGData.flatMap(pngPixelSize)
        var structured: [String: ToolResultStructuredValue] = [
            "app": .object(structuredApp(snapshot.app)),
            "pid": .integer(Int64(snapshot.app.pid)),
            "element_count": .integer(Int64(snapshot.elements.count)),
            "tree_markdown": .string(treeMarkdown),
            "elements": .array(structuredElements(
                for: cached,
                screenshotPixelSize: snapshot.screenshotPNGData == nil
                    || !snapshot.elementFramesMatchScreenshot
                    ? nil
                    : screenshotSize
            )),
            "snapshot_id": .string(cached.token),
            "action_coordinate_space": .string("screenshot_pixels_top_left"),
            "_note": .string("Prefer `element_token`. `elements[].frame` and coordinate-action inputs use screenshot pixels with a top-left origin. `window_bounds` and `capture_bounds` are non-actionable screen-point metadata."),
            "screenshot_available": .bool(snapshot.screenshotPNGData != nil),
        ]

        if !snapshot.selectedElementSummaries.isEmpty {
            structured["selected_elements"] = .array(snapshot.selectedElementSummaries.map { .string($0) })
        }

        if let windowTitle = snapshot.windowTitle, !windowTitle.isEmpty {
            structured["window_title"] = .string(windowTitle)
        }
        if let targetWindowID = snapshot.targetWindowID {
            structured["window_id"] = .integer(Int64(targetWindowID))
        }
        if let targetWindowLayer = snapshot.targetWindowLayer {
            structured["window_layer"] = .integer(Int64(targetWindowLayer))
        }
        if let windowBounds = snapshot.windowBounds {
            structured["window_bounds"] = .object(structuredFrame(windowBounds))
            structured["window_bounds_coordinate_space"] = .string(
                "global_screen_points_non_actionable"
            )
        }
        if let bounds = snapshot.captureBounds {
            structured["capture_bounds"] = .object(structuredFrame(bounds))
        }
        if let screenshotSize {
            structured["screenshot_width"] = .integer(Int64(screenshotSize.width.rounded()))
            structured["screenshot_height"] = .integer(Int64(screenshotSize.height.rounded()))
            structured["screenshot_mime_type"] = .string("image/png")
        }
        if snapshot.screenshotPNGData == nil,
           let diagnostic = snapshot.screenshotCaptureDiagnostic,
           !diagnostic.isEmpty
        {
            structured["screenshot_failure_reason"] = .string(diagnostic)
        }
        if let truncationReason = snapshot.accessibilityTreeTruncationReason {
            structured["ax_tree_truncated"] = .bool(true)
            structured["ax_tree_truncation_reason"] = .string(truncationReason.rawValue)
        }
        if snapshot.accessibilityTreeTruncationReason == .timeout {
            structured["degraded"] = .bool(true)
            structured["degraded_reason"] = .string(
                "ax_tree_timeout: accessibility inspection exceeded \(accessibilityTreeTraversalTimeoutSeconds) seconds. The returned tree is partial; existing element handles remain valid, but absence from the tree is not authoritative."
            )
        } else if snapshot.elements.isEmpty {
            structured["degraded"] = .bool(true)
            structured["degraded_reason"] = .string(
                "ax_tree_empty: the AX walk returned no actionable elements. The window may be a non-AX surface or its accessibility tree was not ready. Do not treat element data as authoritative; re-run get_app_state if the app just launched, otherwise use the screenshot for pixel coordinates."
            )
            structured["escalation"] = .object([
                "recommended": .string("px"),
                "reason": .string("non-AX surface or empty AX tree; act by pixel coordinates from the screenshot when available."),
            ])
        }

        return structured
    }

    func structuredApp(_ app: RunningAppDescriptor) -> [String: ToolResultStructuredValue] {
        var structured: [String: ToolResultStructuredValue] = [
            "name": .string(app.name),
            "pid": .integer(Int64(app.pid)),
        ]
        if let bundleIdentifier = app.bundleIdentifier, !bundleIdentifier.isEmpty {
            structured["bundle_identifier"] = .string(bundleIdentifier)
        }
        return structured
    }

    private func structuredElements(
        for cached: CachedSnapshot,
        screenshotPixelSize: CGSize?
    ) -> [ToolResultStructuredValue] {
        cached.snapshot.elements
            .keys
            .sorted()
            .compactMap { index in
                guard let record = cached.snapshot.elements[index],
                      let handle = cached.handlesByIndex[index]
                else {
                    return nil
                }

                return .object(structuredElement(
                    record,
                    handle: handle,
                    screenshotPixelSize: screenshotPixelSize,
                    windowBounds: cached.snapshot.windowBounds,
                    captureBounds: cached.snapshot.captureBounds
                ))
            }
    }

    private func structuredElement(
        _ record: ElementRecord,
        handle: String,
        screenshotPixelSize: CGSize?,
        windowBounds: CGRect?,
        captureBounds: CGRect?
    ) -> [String: ToolResultStructuredValue] {
        var structured: [String: ToolResultStructuredValue] = [
            "element_index": .integer(Int64(record.index)),
            "element_token": .string(handle),
            "role": .string(record.role ?? "AXUnknown"),
            "settable": .bool(record.isValueSettable),
        ]

        if let label = record.label, !label.isEmpty {
            structured["label"] = .string(label)
        }
        if let value = record.value, !value.isEmpty {
            structured["value"] = .string(value)
        }
        if let localFrame = record.localFrame,
           let screenshotPixelSize,
           let windowBounds,
           let captureBounds,
           let frame = screenshotPixelFrame(
               for: localFrame.offsetBy(
                   dx: windowBounds.minX - captureBounds.minX,
                   dy: windowBounds.minY - captureBounds.minY
               ),
               screenshotPixelSize: screenshotPixelSize,
               windowBounds: captureBounds
           )
        {
            structured["frame"] = .object(structuredFrame(frame))
        }
        if let depth = record.depth {
            structured["depth"] = .integer(Int64(depth))
        }
        if let parentIndex = record.parentIndex {
            structured["parent_index"] = .integer(Int64(parentIndex))
        }
        if let enabled = record.enabled {
            structured["enabled"] = .bool(enabled)
        }
        if !record.prettyActions.isEmpty {
            structured["actions"] = .array(record.prettyActions.map { .string($0) })
        }
        if let identifier = record.identifier, !identifier.isEmpty {
            structured["identifier"] = .string(identifier)
        }

        return structured
    }
}

private func structuredFrame(_ frame: CGRect) -> [String: ToolResultStructuredValue] {
    [
        "x": .number(Double(frame.origin.x)),
        "y": .number(Double(frame.origin.y)),
        "w": .number(Double(frame.size.width)),
        "h": .number(Double(frame.size.height)),
    ]
}

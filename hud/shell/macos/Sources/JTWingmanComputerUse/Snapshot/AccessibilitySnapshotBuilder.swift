import ApplicationServices
import AppKit
import CoreGraphics
import Darwin
import Foundation

/// Maps an AX window element to its WindowServer ID so snapshots can bind accessibility geometry to
/// the captured window without foregrounding the app.
@_silgen_name("_AXUIElementGetWindow")
func _AXUIElementGetWindow(_ element: AXUIElement, _ windowId: UnsafeMutablePointer<CGWindowID>) -> AXError

extension AXUIElement: @retroactive @unchecked Sendable {}
extension AXObserver: @retroactive @unchecked Sendable {}

struct SnapshotWindowRecord: Equatable {
    let windowID: CGWindowID
    let pid: pid_t
    let title: String?
    let bounds: CGRect
    let zIndex: Int
    let isOnScreen: Bool
    let layer: Int

    var area: CGFloat {
        bounds.width * bounds.height
    }

    static func allWindows() -> [SnapshotWindowRecord] {
        enumerate(options: [.excludeDesktopElements])
    }

    static func current(windowID: CGWindowID) -> SnapshotWindowRecord? {
        guard let raw = CGWindowListCopyWindowInfo(
            [.optionIncludingWindow],
            windowID
        ) as? [[String: Any]] else {
            return nil
        }

        return raw.enumerated().compactMap { offset, entry in
            parse(entry, zIndex: raw.count - offset)
        }.first { $0.windowID == windowID }
    }

    static func usableWindows(
        in records: [SnapshotWindowRecord],
        pid: pid_t
    ) -> [SnapshotWindowRecord] {
        records
            .filter { $0.pid == pid && $0.layer == 0 }
            .filter { $0.bounds.width > 1 && $0.bounds.height > 1 }
    }

    static func hasUsableWindow(pid: pid_t) -> Bool {
        !usableWindows(in: allWindows(), pid: pid).isEmpty
    }

    private static func enumerate(options: CGWindowListOption) -> [SnapshotWindowRecord] {
        guard let raw = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
            return []
        }

        let total = raw.count
        return raw.enumerated().compactMap { offset, entry in
            parse(entry, zIndex: total - offset)
        }
    }

    private static func parse(_ entry: [String: Any], zIndex: Int) -> SnapshotWindowRecord? {
        guard
            let rawWindowID = entry[kCGWindowNumber as String] as? NSNumber,
            let rawPID = entry[kCGWindowOwnerPID as String] as? Int,
            let pid = pid_t(exactly: rawPID),
            let boundsDictionary = entry[kCGWindowBounds as String] as? NSDictionary,
            let bounds = CGRect(dictionaryRepresentation: boundsDictionary)
        else {
            return nil
        }

        return SnapshotWindowRecord(
            windowID: CGWindowID(rawWindowID.uint32Value),
            pid: pid,
            title: entry[kCGWindowName as String] as? String,
            bounds: bounds,
            zIndex: zIndex,
            isOnScreen: entry[kCGWindowIsOnscreen as String] as? Bool ?? false,
            layer: entry[kCGWindowLayer as String] as? Int ?? 0
        )
    }
}

enum ExplicitAXWindowScope: Equatable {
    case matched(rootIndices: [Int])
    case unresolved

    var isMatched: Bool {
        if case .matched = self {
            return true
        }

        return false
    }
}

struct AXTopLevelCandidate: Equatable {
    let role: String
    let windowID: CGWindowID?
}

func explicitAXWindowScope(
    candidates: [AXTopLevelCandidate],
    requestedWindowID: CGWindowID
) -> ExplicitAXWindowScope {
    let matchedWindowIndices = candidates.indices.filter { index in
        candidates[index].role == kAXWindowRole as String
            && candidates[index].windowID == requestedWindowID
    }
    guard !matchedWindowIndices.isEmpty else {
        return .unresolved
    }

    let matchedWindowIndexSet = Set(matchedWindowIndices)
    let rootIndices = candidates.indices.filter { index in
        candidates[index].role != kAXWindowRole as String
            || matchedWindowIndexSet.contains(index)
    }
    return .matched(rootIndices: rootIndices)
}

func shouldExposeFocusedState(
    explicitWindowScope: ExplicitAXWindowScope?,
    visitedFocusedElement: Bool
) -> Bool {
    guard let explicitWindowScope else {
        return true
    }

    return explicitWindowScope.isMatched && visitedFocusedElement
}

enum AccessibilitySnapshotBuilder {
    static func build(
        for app: RunningAppDescriptor,
        targetWindowID: CGWindowID? = nil,
        showFullText: Bool = false,
        retryIfWindowsChanged: Bool = true,
        accessibilityTrusted: () -> Bool = { AXIsProcessTrusted() },
        runningApplicationIsCurrent: (RunningAppDescriptor) -> Bool = { app in
            guard !app.runningApplication.isTerminated,
                  let current = NSRunningApplication(
                      processIdentifier: app.pid
                  )
            else {
                return false
            }
            return current.isEqual(app.runningApplication)
        },
        windowRecords: () -> [SnapshotWindowRecord] = { SnapshotWindowRecord.allWindows() }
    ) throws -> AppSnapshot {
        guard accessibilityTrusted() else {
            throw ComputerUseError.permissionDenied("Accessibility permission is required. Grant Accessibility access to JTWingman, then try again.")
        }

        guard runningApplicationIsCurrent(app) else {
            throw ComputerUseError.appNotFound(app.name)
        }

        let appElement = AXUIElementCreateApplication(app.pid)
        setAXSnapshotMessagingTimeout(on: appElement)
        AccessibilityEnablement.shared.assert(pid: app.pid, root: appElement)

        let systemWide = AXUIElementCreateSystemWide()
        let traversalDeadline = ContinuousClock().now.advanced(
            by: .seconds(accessibilityTreeTraversalTimeoutSeconds)
        )
        let focusedApplication = copyElement(systemWide, attribute: kAXFocusedApplicationAttribute)
        if let focusedApplication {
            setAXSnapshotMessagingTimeout(on: focusedApplication)
        }
        let focusedWindowElement = preferredFocusedWindowElement(
            appElement: appElement,
            appPID: app.pid,
            focusedApplication: focusedApplication,
            systemWide: systemWide
        )
        let focusedWindowID = focusedWindowElement.flatMap(windowID(of:))
        let records = windowRecords()
        let selectedWindowRecord = try preferredWindowRecord(
            records: records,
            pid: app.pid,
            targetWindowID: targetWindowID,
            focusedWindowID: focusedWindowID
        )

        let topLevelElements = topLevelChildren(of: appElement)
        let axWindowIDs = Set(topLevelElements.compactMap { element -> CGWindowID? in
            guard stringValue(of: element, attribute: kAXRoleAttribute) == kAXWindowRole as String,
                  boolValue(of: element, attribute: kAXMinimizedAttribute) != true else { return nil }
            return windowID(of: element)
        })
        let applicationWindows = targetWindowID == nil
            ? applicationCaptureWindows(records: records, pid: app.pid, axWindowIDs: axWindowIDs)
            : []
        let explicitTargetWindowID = targetWindowID != nil ? selectedWindowRecord.windowID : nil
        let renderRoots: [AXUIElement]
        let titleRootElement: AXUIElement
        let explicitWindowScope: ExplicitAXWindowScope?
        if let explicitTargetWindowID {
            let candidates = topLevelElements.map { element in
                let role = stringValue(of: element, attribute: kAXRoleAttribute) ?? "AXUnknown"
                return AXTopLevelCandidate(
                    role: role,
                    windowID: role == kAXWindowRole as String ? windowID(of: element) : nil
                )
            }
            let scope = explicitAXWindowScope(
                candidates: candidates,
                requestedWindowID: explicitTargetWindowID
            )
            explicitWindowScope = scope
            titleRootElement = appElement

            switch scope {
            case .matched(let rootIndices):
                renderRoots = rootIndices.map { topLevelElements[$0] }
            case .unresolved:
                renderRoots = []
            }
        } else {
            let rootElement = selectedRootElement(
                appElement: appElement,
                topLevelElements: topLevelElements,
                focusedWindowElement: focusedWindowElement,
                selectedWindowID: selectedWindowRecord.windowID
            )
            let observedIDs = Set(applicationWindows.map(\.windowID))
            renderRoots = [rootElement] + topLevelElements.filter { element in
                !CFEqual(element, rootElement)
                    && windowID(of: element).map { observedIDs.contains($0) } == true
            }
            titleRootElement = rootElement
            explicitWindowScope = nil
        }

        let textCharacterLimit = showFullText ? nil : snapshotTextDefaultCharacterLimit
        let rendered = withAXSnapshotReadCache { () -> (
            lines: [String],
            computerUseLines: [String],
            focusedSummary: String?,
            computerUseFocusedSummary: String?,
            focusedElement: AXUIElement?,
            selectedText: String?,
            selectedElementSummaries: [String],
            computerUseSelectedElementSummaries: [String],
            records: [Int: ElementRecord],
            coordinateNodes: [CoordinateAXNode],
            truncationReason: AccessibilityTreeTruncationReason?,
            rootRole: String?,
            rootTitle: String?
        ) in
            let focusedElement = preferredFocusedElement(
                appElement: appElement,
                appPID: app.pid,
                focusedApplication: focusedApplication,
                systemWide: systemWide
            )
            let renderContext = RenderContext(
                windowBounds: selectedWindowRecord.bounds,
                focusedElement: focusedElement,
                textCharacterLimit: textCharacterLimit,
                deadline: traversalDeadline
            )
            var renderer = TreeRenderer(context: renderContext)
            for rootElement in renderRoots {
                renderer.render(rootElement)
            }
            if explicitTargetWindowID == nil,
               let rootElement = renderRoots.first,
               let menuBar = copyElement(appElement, attribute: kAXMenuBarAttribute),
               !CFEqual(menuBar, rootElement)
            {
                renderer.render(menuBar)
            }
            renderer.finish()
            var rootRole: String?
            var rootTitle: String?
            if renderer.truncationReason != .timeout {
                rootRole = stringValue(of: titleRootElement, attribute: kAXRoleAttribute)
                renderer.finish()
            }
            if renderer.truncationReason != .timeout {
                rootTitle = stringValue(of: titleRootElement, attribute: kAXTitleAttribute)
                renderer.finish()
            }
            let includesFocusedElement = shouldExposeFocusedState(
                explicitWindowScope: explicitWindowScope,
                visitedFocusedElement: renderer.visitedFocusedElement
            )
            let snapshotFocusedElement = includesFocusedElement ? focusedElement : nil
            var selectedText: String?
            if renderer.truncationReason != .timeout {
                selectedText = snapshotFocusedElement.flatMap {
                    copySelectedText($0, characterLimit: textCharacterLimit)
                }
                renderer.finish()
            }
            if renderer.truncationReason == .timeout {
                rootRole = nil
                rootTitle = nil
                selectedText = nil
            }
            for node in renderer.coordinateNodes {
                if let element = node.element {
                    restoreAXDefaultMessagingTimeout(on: element)
                }
            }
            if let snapshotFocusedElement {
                restoreAXDefaultMessagingTimeout(on: snapshotFocusedElement)
            }

            return (
                lines: renderer.lines,
                computerUseLines: renderer.computerUseLines,
                focusedSummary: renderer.focusedSummary,
                computerUseFocusedSummary: renderer.computerUseFocusedSummary,
                focusedElement: snapshotFocusedElement,
                selectedText: selectedText,
                selectedElementSummaries: renderer.selectedElementSummaries,
                computerUseSelectedElementSummaries: renderer.computerUseSelectedElementSummaries,
                records: renderer.records,
                coordinateNodes: renderer.coordinateNodes,
                truncationReason: renderer.truncationReason,
                rootRole: rootRole,
                rootTitle: rootTitle
            )
        }

        let windowTitle = rendered.rootRole == kAXWindowRole as String
            ? rendered.rootTitle ?? selectedWindowRecord.title
            : selectedWindowRecord.title ?? rendered.rootTitle
        let screenshotResult = targetWindowID == nil
            ? ApplicationCapture.pngResult(windows: applicationWindows)
            : WindowCapture.resolve(record: selectedWindowRecord).pngResultIfAvailable()
        // Opening animations can change geometry during AX traversal. Rebuild both the
        // tree and image once, rather than attaching a new image to stale AX frames.
        if targetWindowID == nil, screenshotResult.png == nil, retryIfWindowsChanged {
            do {
                try validateApplicationCaptureWindows(applicationWindows, current: windowRecords())
            } catch {
                Thread.sleep(forTimeInterval: 0.25)
                return try build(
                    for: app, showFullText: showFullText, retryIfWindowsChanged: false,
                    accessibilityTrusted: accessibilityTrusted,
                    runningApplicationIsCurrent: runningApplicationIsCurrent,
                    windowRecords: windowRecords
                )
            }
        }
        let groundedWindowBounds = targetWindowID == nil
            ? selectedWindowRecord.bounds
            : screenshotResult.windowBounds ?? selectedWindowRecord.bounds
        let elementFramesMatchScreenshot = screenshotResult.png == nil
            || targetWindowID == nil || screenshotResult.windowBounds == selectedWindowRecord.bounds

        return AppSnapshot(
            app: app,
            windowTitle: windowTitle,
            windowBounds: groundedWindowBounds,
            targetWindowID: selectedWindowRecord.windowID,
            targetWindowLayer: selectedWindowRecord.layer,
            captureBounds: screenshotResult.windowBounds,
            applicationWindows: applicationWindows,
            screenshotPNGData: screenshotResult.png?.data,
            screenshotPixelSize: screenshotResult.png?.pixelSize,
            screenshotCaptureDiagnostic: screenshotResult.diagnostic,
            elementFramesMatchScreenshot: elementFramesMatchScreenshot,
            accessibilityTreeTruncationReason: rendered.truncationReason,
            treeLines: rendered.lines,
            computerUseTreeLines: rendered.computerUseLines,
            focusedSummary: rendered.focusedSummary,
            computerUseFocusedSummary: rendered.computerUseFocusedSummary,
            focusedElement: rendered.focusedElement,
            selectedText: rendered.selectedText,
            selectedElementSummaries: rendered.selectedElementSummaries,
            computerUseSelectedElementSummaries: rendered.computerUseSelectedElementSummaries,
            elements: rendered.records,
            coordinateNodes: rendered.coordinateNodes
        )
    }

    static func preferredWindowRecord(
        records: [SnapshotWindowRecord],
        pid: pid_t,
        targetWindowID: CGWindowID?,
        focusedWindowID: CGWindowID?
    ) throws -> SnapshotWindowRecord {
        if let targetWindowID {
            guard let target = records.first(where: { $0.windowID == targetWindowID }) else {
                throw ComputerUseError.stateUnavailable("No window with window_id \(targetWindowID) exists for pid \(pid).")
            }
            guard target.pid == pid else {
                throw ComputerUseError.stateUnavailable("window_id \(targetWindowID) belongs to pid \(target.pid), not pid \(pid).")
            }
            return target
        }

        let usable = SnapshotWindowRecord.usableWindows(
            in: records,
            pid: pid
        )

        if let focusedWindowID,
           let focused = usable.first(where: { $0.windowID == focusedWindowID })
        {
            return focused
        }

        let onScreen = usable.filter(\.isOnScreen)
        if let frontmost = onScreen.max(by: { $0.zIndex < $1.zIndex }) {
            return frontmost
        }

        if let largest = usable.max(by: { $0.area < $1.area }) {
            return largest
        }

        throw ComputerUseError.stateUnavailable("No usable background-accessible window was found for pid \(pid).")
    }

    static func topLevelChildren(of appRoot: AXUIElement) -> [AXUIElement] {
        let fromChildren = copyArray(appRoot, attribute: kAXChildrenAttribute) ?? []
        let fromWindows = copyArray(appRoot, attribute: kAXWindowsAttribute) ?? []
        var output = fromChildren

        for window in fromWindows where !output.contains(where: { CFEqual($0, window) }) {
            output.append(window)
        }

        output.forEach { setAXSnapshotMessagingTimeout(on: $0) }

        return output
    }

    private static func selectedRootElement(
        appElement: AXUIElement,
        topLevelElements: [AXUIElement],
        focusedWindowElement: AXUIElement?,
        selectedWindowID: CGWindowID
    ) -> AXUIElement {
        if let matchingWindow = windowElement(in: topLevelElements, matching: selectedWindowID) {
            return matchingWindow
        }

        if let focusedWindow = focusedWindowElementMatching(
            focusedWindowElement,
            selectedWindowID: selectedWindowID
        ) {
            return focusedWindow
        }

        return firstBackgroundAccessibleRootElement(in: topLevelElements) ?? appElement
    }

    private static func preferredFocusedWindowElement(
        appElement: AXUIElement,
        appPID: pid_t,
        focusedApplication: AXUIElement?,
        systemWide: AXUIElement
    ) -> AXUIElement? {
        if let focusedApplication, pid(of: focusedApplication) == appPID {
            return usableWindowElement(from: copyElement(systemWide, attribute: kAXFocusedWindowAttribute))
                ?? usableWindowElement(from: copyElement(focusedApplication, attribute: kAXFocusedWindowAttribute))
                ?? firstWindow(for: focusedApplication)
                ?? usableWindowElement(from: copyElement(appElement, attribute: kAXFocusedWindowAttribute))
                ?? firstWindow(for: appElement)
        }

        return usableWindowElement(from: copyElement(appElement, attribute: kAXFocusedWindowAttribute))
            ?? firstWindow(for: appElement)
    }

    private static func preferredFocusedElement(
        appElement: AXUIElement,
        appPID: pid_t,
        focusedApplication: AXUIElement?,
        systemWide: AXUIElement
    ) -> AXUIElement? {
        if let focusedApplication, pid(of: focusedApplication) == appPID {
            return copyElement(systemWide, attribute: kAXFocusedUIElementAttribute)
                ?? copyElement(focusedApplication, attribute: kAXFocusedUIElementAttribute)
                ?? copyElement(appElement, attribute: kAXFocusedUIElementAttribute)
        }

        return copyElement(appElement, attribute: kAXFocusedUIElementAttribute)
    }

    private static func firstWindow(for appElement: AXUIElement) -> AXUIElement? {
        let windows = copyArray(appElement, attribute: kAXWindowsAttribute) ?? []
        windows.forEach { setAXSnapshotMessagingTimeout(on: $0) }
        return windows.first(where: isUsableWindowElement(_:))
    }

    private static func usableWindowElement(from element: AXUIElement?) -> AXUIElement? {
        guard let element else {
            return nil
        }
        setAXSnapshotMessagingTimeout(on: element)
        guard isUsableWindowElement(element) else {
            return nil
        }

        return element
    }

    private static func isUsableWindowElement(_ element: AXUIElement) -> Bool {
        stringValue(of: element, attribute: kAXRoleAttribute) == kAXWindowRole as String
            && boolValue(of: element, attribute: kAXMinimizedAttribute) != true
    }

    private static func windowElement(in elements: [AXUIElement], matching selectedWindowID: CGWindowID) -> AXUIElement? {
        elements.first { element in
            guard stringValue(of: element, attribute: kAXRoleAttribute) == kAXWindowRole as String else {
                return false
            }

            return windowID(of: element) == selectedWindowID
        }
    }

    private static func focusedWindowElementMatching(_ element: AXUIElement?, selectedWindowID: CGWindowID) -> AXUIElement? {
        guard let element, windowID(of: element) == selectedWindowID else {
            return nil
        }

        return element
    }

    private static func firstBackgroundAccessibleRootElement(in elements: [AXUIElement]) -> AXUIElement? {
        elements.first { element in
            stringValue(of: element, attribute: kAXRoleAttribute) != kAXMenuBarRole as String
        }
    }

    static func windowID(of element: AXUIElement) -> CGWindowID? {
        var windowID: CGWindowID = 0
        let error = _AXUIElementGetWindow(element, &windowID)
        guard error == .success, windowID != 0 else {
            return nil
        }

        return windowID
    }

}

final class AccessibilityEnablement: @unchecked Sendable {
    static let shared = AccessibilityEnablement()

    private let lock = NSLock()
    private var assertedPids: Set<pid_t> = []
    private var nonAssertablePids: Set<pid_t> = []
    private var pumpedPids: Set<pid_t> = []
    private var observers: [pid_t: AXObserver] = [:]

    private init() {}

    func assert(pid: pid_t, root: AXUIElement) {
        let accepted = assertAccessibilityAttributes(pid: pid, root: root)
        guard accepted, markNeedsObserverPump(pid: pid) else {
            return
        }

        registerAccessibilityObserver(pid: pid)
        pumpRunLoopForActivation(duration: 0.5)
    }

    private func assertAccessibilityAttributes(pid: pid_t, root: AXUIElement) -> Bool {
        lock.lock()
        if nonAssertablePids.contains(pid) {
            lock.unlock()
            return false
        }
        lock.unlock()

        let manualResult = AXUIElementSetAttributeValue(
            root,
            "AXManualAccessibility" as CFString,
            kCFBooleanTrue
        )
        let enhancedResult = AXUIElementSetAttributeValue(
            root,
            "AXEnhancedUserInterface" as CFString,
            kCFBooleanTrue
        )

        lock.lock()
        defer { lock.unlock() }

        if manualResult != .success && enhancedResult != .success {
            if !assertedPids.contains(pid) {
                nonAssertablePids.insert(pid)
            }
            return assertedPids.contains(pid)
        }

        assertedPids.insert(pid)
        return true
    }

    private func markNeedsObserverPump(pid: pid_t) -> Bool {
        lock.lock()
        defer { lock.unlock() }

        guard !pumpedPids.contains(pid) else {
            return false
        }

        pumpedPids.insert(pid)
        return true
    }

    private func registerAccessibilityObserver(pid: pid_t) {
        var observer: AXObserver?
        let createResult = AXObserverCreateWithInfoCallback(
            pid,
            accessibilityObserverNoopCallback,
            &observer
        )
        guard createResult == .success, let observer else {
            return
        }

        if let source = AXObserverGetRunLoopSource(observer) as CFRunLoopSource? {
            CFRunLoopAddSource(CFRunLoopGetMain(), source, CFRunLoopMode.defaultMode)
        }

        let root = AXUIElementCreateApplication(pid)
        for notification in [
            kAXFocusedUIElementChangedNotification,
            kAXFocusedWindowChangedNotification,
            kAXApplicationActivatedNotification,
            kAXApplicationDeactivatedNotification,
            kAXApplicationHiddenNotification,
            kAXApplicationShownNotification,
            kAXWindowCreatedNotification,
            kAXWindowMovedNotification,
            kAXWindowResizedNotification,
            kAXValueChangedNotification,
            kAXTitleChangedNotification,
            kAXSelectedChildrenChangedNotification,
            kAXLayoutChangedNotification,
        ] {
            _ = addObserverNotificationPreferRemote(
                observer: observer,
                element: root,
                notification: notification as CFString
            )
        }

        lock.lock()
        observers[pid] = observer
        lock.unlock()
    }

    private func pumpRunLoopForActivation(duration: CFTimeInterval) {
        let endTime = CFAbsoluteTimeGetCurrent() + duration
        while CFAbsoluteTimeGetCurrent() < endTime {
            let remaining = endTime - CFAbsoluteTimeGetCurrent()
            _ = CFRunLoopRunInMode(CFRunLoopMode.defaultMode, remaining, false)
        }
    }

    private func addObserverNotificationPreferRemote(
        observer: AXObserver,
        element: AXUIElement,
        notification: CFString
    ) -> AXError {
        if let function = Self.axObserverAddNotificationAndCheckRemote {
            return function(observer, element, notification, nil)
        }

        return AXObserverAddNotification(observer, element, notification, nil)
    }

    private static let axObserverAddNotificationAndCheckRemote:
        (@convention(c) (AXObserver, AXUIElement, CFString, UnsafeMutableRawPointer?) -> AXError)? = {
            guard
                let symbol = dlsym(
                    UnsafeMutableRawPointer(bitPattern: -2),
                    "AXObserverAddNotificationAndCheckRemote"
                )
            else {
                return nil
            }

            return unsafeBitCast(
                symbol,
                to: (@convention(c) (AXObserver, AXUIElement, CFString, UnsafeMutableRawPointer?) -> AXError).self
            )
        }()
}

private let accessibilityObserverNoopCallback: AXObserverCallbackWithInfo = {
    _, _, _, _, _ in
}

func copyElement(_ element: AXUIElement, attribute: String) -> AXUIElement? {
    if let cache = currentAXSnapshotReadCache() {
        guard
            let value = cache.attributeValue(of: element, attribute: attribute),
            CFGetTypeID(value) == AXUIElementGetTypeID()
        else {
            return nil
        }

        let copied = value as! AXUIElement
        setAXSnapshotMessagingTimeout(on: copied)
        return copied
    }

    var value: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    guard error == .success, let value, CFGetTypeID(value) == AXUIElementGetTypeID() else {
        return nil
    }

    return (value as! AXUIElement)
}

func copyArray(_ element: AXUIElement, attribute: String) -> [AXUIElement]? {
    if let cache = currentAXSnapshotReadCache() {
        let elements = axElementArray(from: cache.attributeValue(of: element, attribute: attribute))
        elements?.forEach { setAXSnapshotMessagingTimeout(on: $0) }
        return elements
    }

    var value: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    guard error == .success, let value else {
        return nil
    }

    return axElementArray(from: value)
}

func axElementArray(from value: CFTypeRef?) -> [AXUIElement]? {
    guard let value else {
        return nil
    }

    if CFGetTypeID(value) == AXUIElementGetTypeID() {
        return [value as! AXUIElement]
    }

    guard CFGetTypeID(value) == CFArrayGetTypeID() else {
        return nil
    }

    let array = unsafeDowncast(value, to: CFArray.self)
    let count = CFArrayGetCount(array)
    var elements: [AXUIElement] = []
    elements.reserveCapacity(count)

    for index in 0..<count {
        guard let raw = CFArrayGetValueAtIndex(array, index) else {
            continue
        }

        let item = Unmanaged<CFTypeRef>.fromOpaque(raw).takeUnretainedValue()
        if CFGetTypeID(item) == AXUIElementGetTypeID() {
            elements.append(item as! AXUIElement)
        }
    }

    return elements
}

func setAXSnapshotMessagingTimeout(on element: AXUIElement) {
    _ = AXUIElementSetMessagingTimeout(element, accessibilityElementMessagingTimeoutSeconds)
}

func restoreAXDefaultMessagingTimeout(on element: AXUIElement) {
    _ = AXUIElementSetMessagingTimeout(element, 0)
}

func copyActions(_ element: AXUIElement) -> [String]? {
    if let cache = currentAXSnapshotReadCache() {
        return cache.copyActions(element)
    }

    var actions: CFArray?
    let error = AXUIElementCopyActionNames(element, &actions)
    guard error == .success else {
        return nil
    }

    return actions as? [String]
}

func attributeValue(of element: AXUIElement, attribute: String) -> CFTypeRef? {
    if let cache = currentAXSnapshotReadCache() {
        return cache.attributeValue(of: element, attribute: attribute)
    }

    var value: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    guard error == .success else {
        return nil
    }

    return value
}

func stringValue(of element: AXUIElement, attribute: String) -> String? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID() {
        guard let string = value as? String else {
            return nil
        }

        return string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : string
    }

    return nil
}

func copySelectedText(_ element: AXUIElement, characterLimit: Int? = snapshotTextDefaultCharacterLimit) -> String? {
    guard let value = stringValue(of: element, attribute: kAXSelectedTextAttribute) else {
        return nil
    }

    let sanitized = sanitizeText(value, characterLimit: characterLimit)
    return sanitized.isEmpty ? nil : sanitized
}

func boolValue(of element: AXUIElement, attribute: String) -> Bool? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFBooleanGetTypeID() {
        return CFBooleanGetValue((value as! CFBoolean))
    }

    return (value as? NSNumber)?.boolValue
}

func pid(of element: AXUIElement) -> pid_t {
    var processIdentifier: pid_t = 0
    AXUIElementGetPid(element, &processIdentifier)
    return processIdentifier
}

func displayIdentifier(_ value: String?) -> String? {
    guard let value, !value.isEmpty, !value.hasPrefix("_NS:") else {
        return nil
    }

    return value
}

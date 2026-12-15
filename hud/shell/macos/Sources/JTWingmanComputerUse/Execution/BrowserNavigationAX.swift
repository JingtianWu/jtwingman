import AppKit
import ApplicationServices
import Foundation

/// Short-lived handles for one navigation. AX references never escape the
/// sequence and are revalidated against live window/tab facts before input.
public final class BrowserNavigationAX: BrowserNavigationIO, @unchecked Sendable {
    private let pid: pid_t
    private var processIdentity: ProcessIdentity?
    private let requestedWindow: CGWindowID?
    private let isSafari: Bool
    private let sendKey: (String) throws -> Void
    private var handles: [AXUIElement] = []
    private var lastState: BrowserNavigationState?
    private var accessibilityRequested = false
    private let deadline = ContinuousClock.now.advanced(by: .seconds(5))

    public static func withFocusProtection<T>(processIdentifier: pid_t,
        operation: () async throws -> T) async rethrows -> T {
        try await ActionFocusGuard.shared.withFocusSuppressed(
            targetPid: processIdentifier,
            priorFrontmost: NSWorkspace.shared.frontmostApplication,
            origin: "browser_navigation", settleInterval: 0.020, action: operation)
    }

    public init(processIdentifier: pid_t, windowID: CGWindowID? = nil,
                pressKey: @escaping (String) throws -> Void) {
        pid = processIdentifier
        requestedWindow = windowID
        isSafari = NSWorkspace.shared.runningApplications.first { $0.processIdentifier == processIdentifier }?.bundleIdentifier == "com.apple.Safari"
        sendKey = pressKey
    }

    public func press(_ key: String) throws {
        try Task.checkCancellation()
        try sendKey(key)
    }

    public func submit() throws -> Bool {
        try Task.checkCancellation()
        guard let expected = lastState, let current = try preflight(),
              current.windowID == expected.windowID,
              current.selectedTab == expected.selectedTab,
              current.addressField != nil,
              current.addressField == expected.addressField,
              let value = current.addressValue,
              !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
        BrowserActionDiagnostic.record("submission", ["pid": String(pid)])
        try sendKey("return")
        return true
    }

    private func preflight() throws -> BrowserNavigationState? {
        do { return try read() }
        catch let error as ComputerUseError {
            guard case .stateUnavailable = error else { throw error }
            return nil // No input dispatched; the caller can safely revalidate.
        }
    }

    private func validateProcessIdentity() throws {
        if let processIdentity { try processIdentity.validate() }
        else { processIdentity = try ProcessIdentity.capture(pid) }
    }

    public func windowIDs() throws -> Set<UInt32> {
        try Task.checkCancellation()
        guard AXIsProcessTrusted() else {
            throw ComputerUseError.permissionDenied("Accessibility permission is required for browser navigation.")
        }
        try validateProcessIdentity()
        let app = AXUIElementCreateApplication(pid)
        requestAccessibility(on: app)
        guard let windows = try value(app, "AXWindows") as? [AXUIElement] else {
            throw ComputerUseError.stateUnavailable("Browser windows could not be enumerated before creation.")
        }
        let ids = windows.compactMap { AccessibilitySnapshotBuilder.windowID(of: $0) }
        guard ids.count == windows.count else {
            throw ComputerUseError.stateUnavailable("An existing browser window could not be identified.")
        }
        return Set(ids)
    }

    public func read() throws -> BrowserNavigationState? {
        try Task.checkCancellation()
        guard AXIsProcessTrusted() else {
            throw ComputerUseError.permissionDenied("Accessibility permission is required for browser navigation.")
        }
        try validateProcessIdentity()
        let app = AXUIElementCreateApplication(pid)
        requestAccessibility(on: app)
        let focusedWindow = try element(app, "AXFocusedWindow")
        let window: AXUIElement?
        if let requestedWindow {
            window = try elements(app, "AXWindows").first {
                AccessibilitySnapshotBuilder.windowID(of: $0) == requestedWindow
            }
        } else { window = focusedWindow }
        guard let window, let windowID = AccessibilitySnapshotBuilder.windowID(of: window) else { return nil }
        let focused = try element(app, "AXFocusedUIElement")
        var tabs: Set<Int> = []
        var selected: [Int] = []
        var hasExplicitTabStrip = false
        var tabOrder: [Int] = []
        var implicitSingleTab = false
        var fields: [AXUIElement] = []
        var documents: [String] = []
        var queue: [(AXUIElement, Bool, Bool)] = [(window, false, false)]
        var index = 0
        let readDeadline = min(deadline, ContinuousClock.now.advanced(by: .milliseconds(200)))
        while index < queue.count {
            try Task.checkCancellation()
            guard index < 384, ContinuousClock.now < readDeadline else {
                throw ComputerUseError.stateUnavailable("Browser chrome probe exceeded its bounded read budget.")
            }
            let (node, inToolbar, inTabGroup) = queue[index]
            index += 1
            let role = try string(node, "AXRole")
            if role == "AXList", try string(node, "AXIdentifier") == "StartPageCollectionView" { continue }
            if role == "AXWebArea" {
                if let url = try value(node, "AXURL") {
                    if let url = url as? URL { documents.append(url.absoluteString) }
                    else if let url = url as? String { documents.append(url) }
                }
                continue // Never traverse or write page content.
            }
            let toolbar = inToolbar || role == "AXToolbar"
            let safariTabStrip = try role == "AXOpaqueProviderGroup"
                && string(node, "AXIdentifier")?.hasPrefix("TabBar?") == true
            let tabGroup = inTabGroup || role == "AXTabGroup" || safariTabStrip
            if safariTabStrip { hasExplicitTabStrip = true }
            if tabGroup && role == "AXRadioButton" {
                hasExplicitTabStrip = true
                let id = token(node)
                tabs.insert(id)
                tabOrder.append(id)
                let identifier = try isSafari ? string(node, "AXIdentifier") : nil
                let safariActive = identifier?.hasPrefix("TabBarTab?") == true
                    && URLComponents(string: identifier ?? "")?.queryItems?.contains(where: { $0.name == "isActive" && $0.value == "true" }) == true
                let selectedAttribute = try value(node, "AXSelected") as? NSNumber
                let selectedValue = try value(node, "AXValue") as? NSNumber
                if selectedAttribute?.boolValue == true || selectedValue?.boolValue == true || safariActive { selected.append(id) }
                continue
            }
            if toolbar && role == "AXTextField" { fields.append(node); continue }
            if ["AXButton", "AXMenuButton", "AXStaticText", "AXImage", "AXRadioButton", "AXCheckBox", "AXSlider", "AXProgressIndicator"].contains(role ?? "") { continue }
            // Browser chrome only; modal sheets are not address fields.
            if role != "AXSheet" {
                queue.append(contentsOf: try elements(node, "AXChildren").map { ($0, toolbar, tabGroup) })
            }
        }
        // Safari omits the tab strip for a single-tab window. Once Cmd+T
        // creates another tab, its explicit tab controls replace this identity.
        if tabs.isEmpty, !hasExplicitTabStrip, isSafari {
            let id = token(window)
            tabs.insert(id)
            selected = [id]
            implicitSingleTab = true
        }
        let field = fields.count == 1 ? fields.first : nil
        let fieldIsFocused = field.map { field in
            focused.map { CFEqual($0, field) } == true
                && focusedWindow.map { CFEqual($0, window) } == true
        } == true
        let state = BrowserNavigationState(windowID: windowID, tabs: tabs,
            selectedTab: selected.count == 1 ? selected.first : nil,
            implicitSingleTab: implicitSingleTab, lastTab: tabOrder.last,
            addressField: fieldIsFocused ? field.map(token) : nil,
            addressValue: try fieldIsFocused ? field.flatMap { try string($0, "AXValue") } : nil,
            documentURL: documents.count == 1 ? documents.first : nil)
        if state != lastState {
            BrowserActionDiagnostic.record("navigation_state", ["pid": String(pid),
                "window": String(windowID), "tab": String(describing: state.selectedTab),
                "tabs": String(tabs.count), "field": String(describing: state.addressField),
                "focused_window_matches": String(focusedWindow.map { CFEqual($0, window) } == true),
                "field_count": String(fields.count), "document_scheme": URL(string: state.documentURL ?? "")?.scheme ?? "nil",
                "value_length": String(state.addressValue?.count ?? -1)])
        }
        lastState = state
        return state
    }

    public func write(_ text: String, field: Int) throws -> Bool {
        // Re-read immediately before writing. A stale field or changed focus
        // must not silently redirect a URL into another control.
        let expected = lastState
        guard let state = try preflight(), state.addressField == field,
              state.windowID == expected?.windowID, state.selectedTab == expected?.selectedTab,
              handles.indices.contains(field) else {
            return false
        }
        let element = handles[field]
        var settable = DarwinBoolean(false)
        let status = AXUIElementIsAttributeSettable(element, "AXValue" as CFString, &settable)
        guard status == .success, settable.boolValue else {
            throw ComputerUseError.stateUnavailable("Browser address value is not writable (AX \(status.rawValue)).")
        }
        try Task.checkCancellation()
        BrowserActionDiagnostic.record("address_write", ["pid": String(pid)])
        let result = AXUIElementSetAttributeValue(element, "AXValue" as CFString, text as CFString)
        guard result == .success else {
            throw ComputerUseError.stateUnavailable("Browser address write was not acknowledged (AX \(result.rawValue)).")
        }
        return true
    }

    private func requestAccessibility(on app: AXUIElement) {
        guard !accessibilityRequested else { return }
        accessibilityRequested = true
        _ = AXUIElementSetMessagingTimeout(app, 0.1)
        // Same opt-in used by snapshots, without their fixed activation pump.
        // Browsers that do not support these attributes can still expose AX.
        _ = AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
        _ = AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
    }

    private func token(_ element: AXUIElement) -> Int {
        if let index = handles.firstIndex(where: { CFEqual($0, element) }) { return index }
        handles.append(element)
        return handles.count - 1
    }

    private func value(_ element: AXUIElement, _ attribute: String) throws -> CFTypeRef? {
        let remaining = ContinuousClock.now.duration(to: deadline)
        guard remaining > .zero else {
            throw ComputerUseError.stateUnavailable("Browser accessibility deadline expired.")
        }
        let seconds = Double(remaining.components.seconds) + Double(remaining.components.attoseconds) / 1e18
        _ = AXUIElementSetMessagingTimeout(element, Float(min(0.1, seconds)))
        var result: CFTypeRef?
        let status = AXUIElementCopyAttributeValue(element, attribute as CFString, &result)
        switch status {
        case .success: return result
        case .attributeUnsupported, .noValue: return nil
        default:
            throw ComputerUseError.stateUnavailable("Browser \(attribute) read failed (AX \(status.rawValue)).")
        }
    }

    private func string(_ element: AXUIElement, _ attribute: String) throws -> String? {
        try value(element, attribute) as? String
    }

    private func element(_ element: AXUIElement, _ attribute: String) throws -> AXUIElement? {
        guard let value = try value(element, attribute), CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return (value as! AXUIElement)
    }

    private func elements(_ element: AXUIElement, _ attribute: String) throws -> [AXUIElement] {
        guard let values = try value(element, attribute) as? [AXUIElement] else { return [] }
        return values
    }
}

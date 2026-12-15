import AppKit
import ApplicationServices
import Foundation

public protocol AppWindowCloseServicing: Sendable {
    func closeWindow(
        bundleIdentifier: String
    ) async throws -> AppWindowCloseDisposition
}

public enum AppWindowCloseDisposition: Sendable, Equatable {
    case closed
    case noOpenWindow
}

public enum AppWindowCloseError: Error, Sendable, Equatable {
    case noPreferredWindow
    case windowNotClosable
    case closeRejected
    case closeTimedOut
}

struct AppWindowCloseTimingPolicy: Sendable, Equatable {
    static let standard = AppWindowCloseTimingPolicy(
        timeout: .seconds(5),
        pollInterval: .milliseconds(50)
    )

    let timeout: Duration
    let pollInterval: Duration
}

struct AppWindowCloseAttributeRead {
    let error: AXError
    let value: CFTypeRef?
}

protocol AppWindowCloseSystem: Sendable {
    @MainActor
    func runningApplications(
        withBundleIdentifier bundleIdentifier: String
    ) -> [NSRunningApplication]

    @MainActor
    func frontmostApplication() -> NSRunningApplication?

    func isProcessTrusted() -> Bool
    func isTerminated(_ application: NSRunningApplication) -> Bool
    func applicationElement(processIdentifier: pid_t) -> AXUIElement
    func setMessagingTimeout(on element: AXUIElement)
    func readAttribute(
        _ attribute: String,
        from element: AXUIElement
    ) -> AppWindowCloseAttributeRead
    func performPress(on element: AXUIElement) -> AXError
}

struct LiveAppWindowCloseSystem: AppWindowCloseSystem {
    @MainActor
    func runningApplications(
        withBundleIdentifier bundleIdentifier: String
    ) -> [NSRunningApplication] {
        NSRunningApplication.runningApplications(
            withBundleIdentifier: bundleIdentifier
        )
    }

    @MainActor
    func frontmostApplication() -> NSRunningApplication? {
        NSWorkspace.shared.frontmostApplication
    }

    func isProcessTrusted() -> Bool {
        AXIsProcessTrusted()
    }

    func isTerminated(_ application: NSRunningApplication) -> Bool {
        application.isTerminated
    }

    func applicationElement(processIdentifier: pid_t) -> AXUIElement {
        AXUIElementCreateApplication(processIdentifier)
    }

    func setMessagingTimeout(on element: AXUIElement) {
        setAXSnapshotMessagingTimeout(on: element)
    }

    func readAttribute(
        _ attribute: String,
        from element: AXUIElement
    ) -> AppWindowCloseAttributeRead {
        var value: CFTypeRef?
        let error = AXUIElementCopyAttributeValue(
            element,
            attribute as CFString,
            &value
        )
        return AppWindowCloseAttributeRead(error: error, value: value)
    }

    func performPress(on element: AXUIElement) -> AXError {
        AXUIElementPerformAction(element, kAXPressAction as CFString)
    }
}

public struct SystemAppWindowCloseService: AppWindowCloseServicing, Sendable {
    private let timing: AppWindowCloseTimingPolicy
    private let system: any AppWindowCloseSystem

    public init() {
        timing = .standard
        system = LiveAppWindowCloseSystem()
    }

    init(
        timing: AppWindowCloseTimingPolicy,
        system: any AppWindowCloseSystem = LiveAppWindowCloseSystem()
    ) {
        self.timing = timing
        self.system = system
    }

    public func closeWindow(
        bundleIdentifier: String
    ) async throws -> AppWindowCloseDisposition {
        guard !bundleIdentifier.isEmpty else {
            throw ComputerUseError.invalidArguments(
                "Missing app bundle identifier."
            )
        }
        guard !AppSafetyPolicy.isBlocked(
            bundleIdentifier: bundleIdentifier
        ) else {
            throw AppSafetyPolicy.permissionDenied(
                bundleIdentifier: bundleIdentifier
            )
        }
        try Task.checkCancellation()

        let application = await preferredRunningApplication(
            bundleIdentifier: bundleIdentifier
        )
        try Task.checkCancellation()
        guard let application else {
            return .noOpenWindow
        }

        guard system.isProcessTrusted() else {
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        }

        let appElement = system.applicationElement(
            processIdentifier: application.processIdentifier
        )
        system.setMessagingTimeout(on: appElement)
        let windows = try windowElements(of: appElement)
        try Task.checkCancellation()
        guard !windows.isEmpty else {
            return .noOpenWindow
        }
        guard let window = try preferredWindow(
            of: appElement,
            among: windows
        ) else {
            throw AppWindowCloseError.noPreferredWindow
        }
        guard let closeButton = try elementValue(
            of: window,
            attribute: kAXCloseButtonAttribute as String
        ) else {
            throw AppWindowCloseError.windowNotClosable
        }
        try ensureEnabled(closeButton)

        try Task.checkCancellation()
        let priorFrontmost = await system.frontmostApplication()
        try Task.checkCancellation()
        let actionResult = ActionFocusGuard.shared.withFocusSuppressed(
            targetPid: application.processIdentifier,
            priorFrontmost: priorFrontmost,
            origin: "close_window.AXPress"
        ) {
            system.performPress(on: closeButton)
        }
        switch actionResult {
        case .success, .cannotComplete:
            break
        case .apiDisabled:
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        case .actionUnsupported, .attributeUnsupported:
            throw AppWindowCloseError.windowNotClosable
        default:
            throw AppWindowCloseError.closeRejected
        }

        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: timing.timeout)
        while true {
            try Task.checkCancellation()
            let isClosed = try targetWindowIsClosed(
                window,
                application: application,
                appElement: appElement
            )
            try Task.checkCancellation()
            if isClosed {
                return .closed
            }
            guard clock.now < deadline else {
                throw AppWindowCloseError.closeTimedOut
            }
            try await Task.sleep(for: timing.pollInterval)
        }
    }

    @MainActor
    private func preferredRunningApplication(
        bundleIdentifier: String
    ) -> NSRunningApplication? {
        let applications = system.runningApplications(
            withBundleIdentifier: bundleIdentifier
        ).filter { !system.isTerminated($0) }
        return applications.first(where: \.isActive)
            ?? applications.max {
                ($0.launchDate ?? .distantPast)
                    < ($1.launchDate ?? .distantPast)
            }
    }

    private func preferredWindow(
        of appElement: AXUIElement,
        among windows: [AXUIElement]
    ) throws -> AXUIElement? {
        for attribute in [
            kAXFocusedWindowAttribute as String,
            kAXMainWindowAttribute as String,
        ] {
            guard let candidate = try elementValue(
                of: appElement,
                attribute: attribute
            ), try stringValue(
                of: candidate,
                attribute: kAXRoleAttribute as String
            ) == kAXWindowRole as String,
                windows.contains(where: { CFEqual($0, candidate) })
            else {
                continue
            }
            return candidate
        }
        return nil
    }

    private func targetWindowIsClosed(
        _ window: AXUIElement,
        application: NSRunningApplication,
        appElement: AXUIElement
    ) throws -> Bool {
        if system.isTerminated(application) {
            return true
        }
        do {
            return try !windowElements(of: appElement).contains {
                CFEqual($0, window)
            }
        } catch {
            if system.isTerminated(application) {
                return true
            }
            throw error
        }
    }

    private func windowElements(
        of appElement: AXUIElement
    ) throws -> [AXUIElement] {
        let read = system.readAttribute(
            kAXWindowsAttribute as String,
            from: appElement
        )
        switch read.error {
        case .success:
            guard let value = read.value else { return [] }
            guard let windows = axElementArray(from: value) else {
                throw AppWindowCloseError.closeRejected
            }
            windows.forEach { system.setMessagingTimeout(on: $0) }
            return windows
        case .noValue:
            return []
        case .attributeUnsupported:
            throw AppWindowCloseError.closeRejected
        case .apiDisabled:
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        default:
            throw AppWindowCloseError.closeRejected
        }
    }

    private func elementValue(
        of element: AXUIElement,
        attribute: String
    ) throws -> AXUIElement? {
        let read = system.readAttribute(attribute, from: element)
        switch read.error {
        case .success:
            guard let value = read.value else { return nil }
            guard CFGetTypeID(value) == AXUIElementGetTypeID() else {
                return nil
            }
            let result = value as! AXUIElement
            system.setMessagingTimeout(on: result)
            return result
        case .noValue, .attributeUnsupported:
            return nil
        case .apiDisabled:
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        default:
            throw AppWindowCloseError.closeRejected
        }
    }

    private func stringValue(
        of element: AXUIElement,
        attribute: String
    ) throws -> String? {
        let read = system.readAttribute(attribute, from: element)
        switch read.error {
        case .success:
            return read.value as? String
        case .noValue, .attributeUnsupported:
            return nil
        case .apiDisabled:
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        default:
            throw AppWindowCloseError.closeRejected
        }
    }

    private func ensureEnabled(_ element: AXUIElement) throws {
        let read = system.readAttribute(
            kAXEnabledAttribute as String,
            from: element
        )
        switch read.error {
        case .success:
            guard let value = read.value else {
                throw AppWindowCloseError.windowNotClosable
            }
            let enabled: Bool?
            if CFGetTypeID(value) == CFBooleanGetTypeID() {
                enabled = CFBooleanGetValue((value as! CFBoolean))
            } else {
                enabled = (value as? NSNumber)?.boolValue
            }
            guard enabled == true else {
                throw AppWindowCloseError.windowNotClosable
            }
        case .noValue, .attributeUnsupported:
            throw AppWindowCloseError.windowNotClosable
        case .apiDisabled:
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        default:
            throw AppWindowCloseError.closeRejected
        }
    }
}

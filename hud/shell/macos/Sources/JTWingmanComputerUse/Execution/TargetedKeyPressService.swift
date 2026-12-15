import AppKit
import ApplicationServices
import Darwin

public protocol TargetedKeyPressServicing: Sendable {
    func pressKey(
        _ specification: String,
        processIdentifier: pid_t
    ) throws
}

enum TargetedProcessValidation {
    static func runningApplication(
        processIdentifier: pid_t,
        expectedApplication: NSRunningApplication? = nil
    ) throws -> NSRunningApplication {
        let identity = try ProcessIdentity.capture(processIdentifier)
        // Application metadata is discovery, not proof of process liveness.
        let candidate = NSWorkspace.shared.runningApplications.first { $0.processIdentifier == processIdentifier }
        guard candidate != nil else { throw ComputerUseError.stateUnavailable("The live process has no available application metadata.") }
        try identity.validate()
        let terminated = candidate?.isTerminated
        let matches = candidate.map { app in expectedApplication.map { app.isEqual($0) } ?? true }
        guard processIdentifier > 0, let application = candidate,
              terminated == false, matches == true else {
            let exists = kill(processIdentifier, 0)
            BrowserActionDiagnostic.record("process_validation_failed", [
                "pid": String(processIdentifier), "resolved": String(candidate != nil),
                "terminated": String(describing: terminated), "identity_matches": String(describing: matches),
                "kill_zero": String(exists), "errno": String(errno),
                "listed": String(NSWorkspace.shared.runningApplications.contains { $0.processIdentifier == processIdentifier }),
                "expected_terminated": String(describing: expectedApplication?.isTerminated)
            ])
            throw ComputerUseError.stateUnavailable("Application metadata does not match the live process.")
        }
        if let bundleIdentifier = application.bundleIdentifier,
           AppSafetyPolicy.isBlocked(bundleIdentifier: bundleIdentifier)
        {
            throw AppSafetyPolicy.permissionDenied(
                bundleIdentifier: bundleIdentifier
            )
        }
        return application
    }
}

public struct SystemTargetedKeyPressService: TargetedKeyPressServicing {
    public init() {}

    public func pressKey(
        _ specification: String,
        processIdentifier: pid_t
    ) throws {
        _ = try TargetedProcessValidation.runningApplication(
            processIdentifier: processIdentifier
        )
        guard CGPreflightPostEventAccess() else {
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        }
        BrowserActionDiagnostic.record("pid_key", ["pid": String(processIdentifier), "key": specification])
        try InputSimulation.pressKey(
            specification,
            pid: processIdentifier
        )
    }
}

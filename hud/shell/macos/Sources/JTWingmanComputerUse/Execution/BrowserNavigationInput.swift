import AppKit
import CoreGraphics

/// Owns command focus for one navigation, transferring it when a window is created.
public final class BrowserNavigationInput: BrowserNavigationIO {
    private let pid: pid_t
    private var windowID: CGWindowID?
    private var lease: (any TargetedWindowInputLeasing)?
    private var creationGuard: ActionFocusSuppressionLease?
    private var identity: ProcessIdentity?
    private let previousApp: NSRunningApplication?
    private var native: BrowserNavigationAX!
    public init(pid: pid_t, windowID: CGWindowID?) {
        self.pid = pid
        self.previousApp = NSWorkspace.shared.frontmostApplication
        self.windowID = windowID
        rebuild()
    }
    private func rebuild() {
        native = BrowserNavigationAX(processIdentifier: pid, windowID: windowID) { [unowned self] key in
            try self.press(key)
        }
    }
    private func validateIdentity() throws {
        if let identity { try identity.validate() }
        else { identity = try ProcessIdentity.capture(pid) }
    }
    public func bind(windowID: UInt32) throws {
        try validateIdentity()
        if self.windowID != windowID {
            try lease?.finish()
            lease = nil
            self.windowID = windowID
            rebuild()
        }
        try ensureLease()
        creationGuard?.release()
        creationGuard = nil
    }
    private func ensureLease() throws {
        guard lease == nil else { return }
        guard let windowID else {
            if creationGuard == nil, let previousApp, previousApp.processIdentifier != pid {
                creationGuard = ActionFocusGuard.shared.leaseSuppression(targetPid: pid, restoreTo: previousApp)
            }
            return
        }
        lease = try SystemTargetedWindowInputService(restoresCommandFocus: false).begin(processIdentifier: pid, windowID: windowID)
    }
    public func read() throws -> BrowserNavigationState? { try validateIdentity(); return try native.read() }
    public func windowIDs() throws -> Set<UInt32> { try validateIdentity(); return try native.windowIDs() }
    public func write(_ value: String, field: Int) throws -> Bool { try native.write(value, field: field) }
    public func submit() throws -> Bool { try native.submit() }
    public func press(_ key: String) throws {
        try validateIdentity()
        try ensureLease()
        BrowserActionDiagnostic.record("transaction_key", ["key": key, "window": String(describing: windowID)])
        if let lease { try lease.pressKey(key) }
        else { try SystemTargetedKeyPressService().pressKey(key, processIdentifier: pid) }
        if key == "return" { try finish() }
    }
    public func finish() throws {
        defer { creationGuard?.release(); creationGuard = nil }
        let session = lease
        lease = nil
        try session?.finish()
    }
    deinit { try? lease?.finish() }
}

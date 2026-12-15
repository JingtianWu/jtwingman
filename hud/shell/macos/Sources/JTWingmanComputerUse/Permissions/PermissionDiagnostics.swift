import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit

public enum PermissionStatusAttribution: String, Sendable {
    case runningApp
    case developmentBundle
    case cliProcess
}

public struct PermissionStatusSource: Sendable, Equatable {
    public let attribution: PermissionStatusAttribution
    public let processIdentifier: Int32
    public let parentProcessIdentifier: Int32
    public let executablePath: String?
    public let bundleIdentifier: String?
    public let bundlePath: String?
    public let note: String

    public init(
        attribution: PermissionStatusAttribution,
        processIdentifier: Int32,
        parentProcessIdentifier: Int32,
        executablePath: String?,
        bundleIdentifier: String?,
        bundlePath: String?,
        note: String
    ) {
        self.attribution = attribution
        self.processIdentifier = processIdentifier
        self.parentProcessIdentifier = parentProcessIdentifier
        self.executablePath = executablePath
        self.bundleIdentifier = bundleIdentifier
        self.bundlePath = bundlePath
        self.note = note
    }
}

public struct PermissionDiagnostics: Sendable, Equatable {
    public let accessibilityTrusted: Bool
    public let screenCaptureGranted: Bool
    public let persistedAccessibilityAuthorization: Bool?
    public let persistedScreenRecordingAuthorization: Bool?
    public let source: PermissionStatusSource

    public init(
        accessibilityTrusted: Bool,
        screenCaptureGranted: Bool,
        persistedAccessibilityAuthorization: Bool? = nil,
        persistedScreenRecordingAuthorization: Bool? = nil,
        source: PermissionStatusSource = PermissionSupport.currentPermissionStatusSource()
    ) {
        self.accessibilityTrusted = accessibilityTrusted
        self.screenCaptureGranted = screenCaptureGranted
        self.persistedAccessibilityAuthorization = persistedAccessibilityAuthorization
        self.persistedScreenRecordingAuthorization = persistedScreenRecordingAuthorization
        self.source = source
    }

    public static func current() async -> PermissionDiagnostics {
        await current(tccStore: .current)
    }

    static func current(tccStore: TCCPermissionStore) async -> PermissionDiagnostics {
        async let runtimeScreenCaptureGranted = probeScreenRecording()
        return await current(
            tccStore: tccStore,
            runtimeAccessibilityTrusted: AXIsProcessTrusted(),
            runtimeScreenCaptureGranted: runtimeScreenCaptureGranted
        )
    }

    static func current(
        tccStore: TCCPermissionStore,
        runtimeAccessibilityTrusted: Bool,
        runtimeScreenCaptureGranted: Bool,
        source: PermissionStatusSource = PermissionSupport.currentPermissionStatusSource()
    ) -> PermissionDiagnostics {
        PermissionDiagnostics(
            persisted: tccStore.currentAuthorizations(
                clients: PermissionSupport.currentPermissionClients()
            ),
            runtimeAccessibilityTrusted: runtimeAccessibilityTrusted,
            runtimeScreenCaptureGranted: runtimeScreenCaptureGranted,
            source: source
        )
    }

    init(
        persisted: TCCPermissionAuthorizations,
        runtimeAccessibilityTrusted: Bool,
        runtimeScreenCaptureGranted: Bool,
        source: PermissionStatusSource = PermissionSupport.currentPermissionStatusSource()
    ) {
        self.init(
            accessibilityTrusted: runtimeAccessibilityTrusted,
            screenCaptureGranted: runtimeScreenCaptureGranted,
            persistedAccessibilityAuthorization: persisted.accessibility,
            persistedScreenRecordingAuthorization: persisted.screenRecording,
            source: source
        )
    }

    public var summary: String {
        "Permissions: accessibility=\(accessibilityTrusted ? "granted" : "missing"), screenRecording=\(screenCaptureGranted ? "granted" : "missing")"
    }

    public var missingPermissions: [SystemPermissionKind] {
        SystemPermissionKind.allCases.filter { !isGranted($0) }
    }

    public func isGranted(_ permission: SystemPermissionKind) -> Bool {
        switch permission {
        case .accessibility:
            return accessibilityTrusted
        case .screenRecording:
            return screenCaptureGranted
        }
    }

    public var allGranted: Bool {
        accessibilityTrusted && screenCaptureGranted
    }
}

private func probeScreenRecording() async -> Bool {
    await screenRecordingPermissionProbe(
        timeoutInterval: 5,
        start: { completion in
            SCShareableContent.getExcludingDesktopWindows(
                false,
                onScreenWindowsOnly: true
            ) { content, error in
                completion(content != nil && error == nil)
            }
        },
        fallback: {
            CGPreflightScreenCaptureAccess()
        }
    )
}

func screenRecordingPermissionProbe(
    timeoutInterval: TimeInterval,
    start: @escaping @Sendable (
        @escaping @Sendable (Bool) -> Void
    ) -> Void,
    fallback: @escaping @Sendable () -> Bool
) async -> Bool {
    precondition(timeoutInterval >= 0)
    return await withCheckedContinuation { continuation in
        let gate = ScreenRecordingProbeGate(continuation: continuation)
        start { result in
            gate.resume(returning: result)
        }
        DispatchQueue.global(qos: .utility).asyncAfter(
            deadline: .now() + timeoutInterval
        ) {
            gate.resume(using: fallback)
        }
    }
}

private final class ScreenRecordingProbeGate: @unchecked Sendable {
    private let lock = NSLock()
    private var didResume = false
    private let continuation: CheckedContinuation<Bool, Never>

    init(continuation: CheckedContinuation<Bool, Never>) {
        self.continuation = continuation
    }

    func resume(returning result: Bool) {
        lock.lock()
        guard !didResume else {
            lock.unlock()
            return
        }
        didResume = true
        lock.unlock()
        continuation.resume(returning: result)
    }

    func resume(using result: @Sendable () -> Bool) {
        lock.lock()
        guard !didResume else {
            lock.unlock()
            return
        }
        didResume = true
        lock.unlock()
        continuation.resume(returning: result())
    }
}

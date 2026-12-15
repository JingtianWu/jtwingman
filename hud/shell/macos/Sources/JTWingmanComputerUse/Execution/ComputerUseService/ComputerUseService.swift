import CoreGraphics
import Foundation

struct SnapshotWindowKey: Hashable, Sendable {
    let pid: pid_t
    let targetWindowID: CGWindowID?
}

struct CachedSnapshot {
    let windowKey: SnapshotWindowKey
    let snapshot: AppSnapshot
    let token: String
    let appKeys: Set<String>
    let handlesByIndex: [Int: String]
    let indexByHandle: [String: Int]
}

struct ComputerUseServiceDependencies {
    let listCatalog: () -> [ListedAppDescriptor]
    let listInstalledCatalog: () -> [InstalledAppDescriptor]
    let resolveOrLaunchApp: (String) throws -> RunningAppDescriptor
    let buildSnapshot: (RunningAppDescriptor, Bool) throws -> AppSnapshot
    let makeSnapshotToken: () -> String

    static func live() -> ComputerUseServiceDependencies {
        ComputerUseServiceDependencies(
            listCatalog: {
                AppDiscovery.listCatalog()
            },
            listInstalledCatalog: {
                AppDiscovery.listInstalledCatalog()
            },
            resolveOrLaunchApp: { query in
                try BlockingAsyncBridge.run {
                    try await AppDiscovery.resolveOrLaunchInBackground(query)
                }
            },
            buildSnapshot: { app, showFullText in
                try AccessibilitySnapshotBuilder.build(for: app, showFullText: showFullText)
            },
            makeSnapshotToken: {
                UUID().uuidString
            }
        )
    }
}

struct AppStateReadinessPolicy {
    let timeout: TimeInterval
    let pollInterval: TimeInterval

    static let live = AppStateReadinessPolicy(
        timeout: 20,
        pollInterval: 0.250
    )
}

/// Controls whether repeated observations may resolve or launch a new process.
public enum ComputerUseObservationResolutionPolicy: Sendable, Equatable {
    case resolveOrLaunch
    case resolveOrLaunchOnceThenPinProcess
}

enum ComputerUseApplicationLifecycleState: String {
    case notRunning = "not_running"
    case runningWithoutUsableWindow = "running_without_usable_window"
}

typealias ComputerUseScrollAction = (
    ScrollResolvedTarget,
    Int32,
    Int32,
    AppSnapshot,
    Bool
) throws -> ComputerUseActionOutcome

typealias ComputerUsePinnedWindowUsability = (
    RunningAppDescriptor
) throws -> Bool

private func livePinnedWindowUsability(
    _ app: RunningAppDescriptor
) throws -> Bool {
    _ = try TargetedProcessValidation.runningApplication(
        processIdentifier: app.pid,
        expectedApplication: app.runningApplication
    )
    return SnapshotWindowRecord.hasUsableWindow(pid: app.pid)
}

public final class ComputerUseService: @unchecked Sendable, ComputerUseToolServicing {
    let dependencies: ComputerUseServiceDependencies
    let appStateReadinessPolicy: AppStateReadinessPolicy
    let readinessNow: () -> Date
    let readinessSleep: (TimeInterval) -> Void
    let scrollAction: ComputerUseScrollAction
    let targetedKeyPressService: any TargetedKeyPressServicing
    let pinnedWindowUsability: ComputerUsePinnedWindowUsability
    let lock = NSLock()
    public var postActionObservationEnabled = false
    package var preservesPostActionFailureEvidence = false
    /// The default preserves the launch-capable behavior of `get_app_state`.
    public var observationResolutionPolicy:
        ComputerUseObservationResolutionPolicy = .resolveOrLaunch
    var cacheByWindowKey: [SnapshotWindowKey: CachedSnapshot] = [:]
    var windowKeyByAppKey: [String: SnapshotWindowKey] = [:]
    var pinnedAppByAppKey: [String: RunningAppDescriptor] = [:]

    public init() {
        self.dependencies = .live()
        self.appStateReadinessPolicy = .live
        self.readinessNow = Date.init
        self.readinessSleep = { Thread.sleep(forTimeInterval: $0) }
        self.scrollAction = ScrollAction.perform
        self.targetedKeyPressService = SystemTargetedKeyPressService()
        self.pinnedWindowUsability = livePinnedWindowUsability
    }

    init(
        dependencies: ComputerUseServiceDependencies,
        appStateReadinessPolicy: AppStateReadinessPolicy = .live,
        readinessNow: @escaping () -> Date = Date.init,
        readinessSleep: @escaping (TimeInterval) -> Void = { Thread.sleep(forTimeInterval: $0) },
        scrollAction: @escaping ComputerUseScrollAction = ScrollAction.perform,
        targetedKeyPressService: any TargetedKeyPressServicing =
            SystemTargetedKeyPressService(),
        pinnedWindowUsability: @escaping ComputerUsePinnedWindowUsability =
            livePinnedWindowUsability
    ) {
        self.dependencies = dependencies
        self.appStateReadinessPolicy = appStateReadinessPolicy
        self.readinessNow = readinessNow
        self.readinessSleep = readinessSleep
        self.scrollAction = scrollAction
        self.targetedKeyPressService = targetedKeyPressService
        self.pinnedWindowUsability = pinnedWindowUsability
    }

    func notImplemented(_ toolName: String) -> ComputerUseError {
        .stateUnavailable("\(toolName) is not implemented.")
    }
}

extension ComputerUseService: ComputerUsePostActionObservationConfigurable {}

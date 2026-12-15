import AppKit
import Foundation
import JTWingmanComputerUse

public struct RealtimeHostRuntimeSnapshot: Sendable, Equatable {
    public let activeAppBundleID: String?
    public let runningAppBundleIDs: [String]

    public init(
        activeAppBundleID: String?,
        runningAppBundleIDs: [String]
    ) {
        self.activeAppBundleID = activeAppBundleID
        self.runningAppBundleIDs = runningAppBundleIDs
    }
}

public protocol RealtimeHostRuntimeInspecting: Sendable {
    func runtimeSnapshot() async -> RealtimeHostRuntimeSnapshot
}

public struct NSWorkspaceRuntimeInspector: RealtimeHostRuntimeInspecting {
    public init() {}

    public func runtimeSnapshot() async -> RealtimeHostRuntimeSnapshot {
        await MainActor.run {
            RealtimeHostRuntimeSnapshot(
                activeAppBundleID: NSWorkspace.shared.frontmostApplication?
                    .bundleIdentifier,
                runningAppBundleIDs: NSWorkspace.shared.runningApplications
                    .compactMap(\.bundleIdentifier)
            )
        }
    }
}

public protocol RealtimeBrowserWindowCatalogProviding: Sendable {
    func browserWindows() async -> [RuntimeBrowserWindow]
}

public struct SystemRealtimeBrowserWindowCatalogProvider:
    RealtimeBrowserWindowCatalogProviding
{
    typealias HostStateProvider = @Sendable () async -> (
        browserBundleIDs: Set<String>,
        frontmostPID: pid_t?
    )

    private static let maximumWindowCount = 32
    private static let maximumTitleCharacters = 200

    private let inspector: any ComputerUseWindowInspecting
    private let hostStateProvider: HostStateProvider

    public init(
        inspector: any ComputerUseWindowInspecting =
            SystemComputerUseWindowInspector()
    ) {
        self.inspector = inspector
        self.hostStateProvider = Self.liveHostState
    }

    init(
        inspector: any ComputerUseWindowInspecting,
        hostStateProvider: @escaping HostStateProvider
    ) {
        self.inspector = inspector
        self.hostStateProvider = hostStateProvider
    }

    public func browserWindows() async -> [RuntimeBrowserWindow] {
        let windows = inspector.usableWindows()
        guard !windows.isEmpty else { return [] }

        let hostState = await hostStateProvider()

        var eligible = windows.filter { window in
            window.isOnScreen
                && hostState.browserBundleIDs.contains(
                    window.ownerBundleIdentifier.lowercased()
                )
        }
        eligible.sort {
            if $0.zOrder != $1.zOrder {
                return $0.zOrder > $1.zOrder
            }
            return $0.windowID < $1.windowID
        }
        let frontmostWindowID = hostState.frontmostPID.flatMap { pid in
            let focusedWindowID = inspector.focusedWindow(
                processIdentifier: pid
            )?.windowID
            return eligible.first {
                $0.ownerProcessIdentifier == pid
                    && $0.windowID == focusedWindowID
            }?.windowID ?? eligible.first {
                $0.ownerProcessIdentifier == pid
            }?.windowID
        }

        return eligible
            .sorted {
                let lhsFrontmost = $0.windowID == frontmostWindowID
                let rhsFrontmost = $1.windowID == frontmostWindowID
                if lhsFrontmost != rhsFrontmost {
                    return lhsFrontmost
                }
                if $0.zOrder != $1.zOrder {
                    return $0.zOrder > $1.zOrder
                }
                return $0.windowID < $1.windowID
            }
            .prefix(Self.maximumWindowCount)
            .map { window in
                RuntimeBrowserWindow(
                    windowID: window.windowID,
                    bundleID: window.ownerBundleIdentifier,
                    title: Self.normalizedTitle(window.title),
                    isFrontmost: window.windowID == frontmostWindowID
                )
            }
    }

    @Sendable private static func liveHostState() async -> (
        browserBundleIDs: Set<String>,
        frontmostPID: pid_t?
    ) {
        await MainActor.run { () -> (
            browserBundleIDs: Set<String>,
            frontmostPID: pid_t?
        ) in
            let handlers = RealtimeWebApplicationCapability.probes.flatMap {
                NSWorkspace.shared.urlsForApplications(toOpen: $0)
            }
            let identifiers: [String] = handlers.compactMap {
                applicationURL -> String? in
                guard let bundle = Bundle(url: applicationURL),
                      let bundleIdentifier = bundle.bundleIdentifier,
                      RealtimeBrowserApplicationCapability.recognizes(
                          bundleIdentifier: bundleIdentifier,
                          infoDictionary: bundle.infoDictionary
                      )
                else {
                    return nil
                }
                return bundleIdentifier.lowercased()
            }
            return (
                Set(identifiers),
                NSWorkspace.shared.frontmostApplication?.processIdentifier
            )
        }
    }

    private static func normalizedTitle(_ title: String?) -> String? {
        guard let title else { return nil }
        let normalized = title
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        guard !normalized.isEmpty else { return nil }
        return String(normalized.prefix(maximumTitleCharacters))
    }
}

public struct RealtimeRuntimeContextCollector: Sendable {
    private let inspector: any RealtimeHostRuntimeInspecting
    private let browserWindowProvider:
        any RealtimeBrowserWindowCatalogProviding

    public init() {
        self.init(
            inspector: NSWorkspaceRuntimeInspector(),
            browserWindowProvider:
                SystemRealtimeBrowserWindowCatalogProvider()
        )
    }

    public init(
        inspector: any RealtimeHostRuntimeInspecting,
        browserWindowProvider: any RealtimeBrowserWindowCatalogProviding
    ) {
        self.inspector = inspector
        self.browserWindowProvider = browserWindowProvider
    }

    /// The runtime context, with the displays' numbers (listed only when there is more than one)
    /// and their screenshots' state while screen context is on.
    public func collect(
        monitors: [MonitorReference] = [],
        issues: [String] = [],
        screenContext: ScreenContextState? = nil
    ) async -> RuntimePromptContext {
        async let runtime = inspector.runtimeSnapshot()
        async let browserWindows = browserWindowProvider.browserWindows()
        let (snapshot, windows) = await (runtime, browserWindows)

        let activeBundleID = Self.verifiedBundleID(
            snapshot.activeAppBundleID
        )
        let runningBundleIDs = Array(Set(
            snapshot.runningAppBundleIDs.compactMap(Self.verifiedBundleID)
        )).sorted()
        return RuntimePromptContext(
            context: RuntimeContext(
                activeAppBundleID: activeBundleID,
                runningAppBundleIDs: runningBundleIDs.isEmpty
                    ? nil
                    : runningBundleIDs,
                browserWindows: windows.isEmpty ? nil : windows,
                monitors: monitors.count > 1 ? monitors : nil,
                screenContext: screenContext
            ),
            issues: issues
        )
    }

    private static func verifiedBundleID(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(
            in: .whitespacesAndNewlines
        ), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }
}

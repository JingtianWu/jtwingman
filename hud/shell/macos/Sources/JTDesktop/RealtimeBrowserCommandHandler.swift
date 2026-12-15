import AppKit
import Darwin
import Foundation
import JTWingmanComputerUse

public protocol RealtimeBrowserCommandHandling: Sendable {
    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult
}

struct RealtimeBrowserRuntimeTarget: Sendable, Equatable {
    let application: RealtimeResolvedApplication
    let processIdentifier: pid_t
}

protocol RealtimeBrowserRuntimeInspecting: Sendable {
    func frontmostApplication() async -> RealtimeBrowserRuntimeTarget?

    func runningApplication(
        bundleIdentifier: String
    ) async -> RealtimeBrowserRuntimeTarget?
}

struct NSWorkspaceRealtimeBrowserRuntimeInspector:
    RealtimeBrowserRuntimeInspecting
{
    func frontmostApplication() async -> RealtimeBrowserRuntimeTarget? {
        await MainActor.run {
            guard let runningApplication = NSWorkspace.shared
                .frontmostApplication
            else {
                return nil
            }
            return Self.target(for: runningApplication)
        }
    }

    func runningApplication(
        bundleIdentifier: String
    ) async -> RealtimeBrowserRuntimeTarget? {
        let runningApplications = NSRunningApplication.runningApplications(
            withBundleIdentifier: bundleIdentifier
        ).filter { !$0.isTerminated }
        let runningApplication = runningApplications.first(where: \.isActive)
            ?? runningApplications.max {
                ($0.launchDate ?? .distantPast)
                    < ($1.launchDate ?? .distantPast)
            }
        guard let runningApplication else { return nil }
        return Self.target(for: runningApplication)
    }

    private static func target(
        for runningApplication: NSRunningApplication
    ) -> RealtimeBrowserRuntimeTarget? {
        guard !runningApplication.isTerminated,
              let bundleIdentifier = runningApplication.bundleIdentifier,
              !bundleIdentifier.isEmpty,
              let applicationURL = runningApplication.bundleURL
                ?? NSWorkspace.shared.urlForApplication(
                    withBundleIdentifier: bundleIdentifier
                )
        else {
            return nil
        }
        let name = runningApplication.localizedName
            ?? applicationURL.deletingPathExtension().lastPathComponent
        return RealtimeBrowserRuntimeTarget(
            application: RealtimeResolvedApplication(
                entry: AppCatalogEntry(
                    name: name,
                    bundleID: bundleIdentifier
                ),
                applicationURL: applicationURL
            ),
            processIdentifier: runningApplication.processIdentifier
        )
    }
}

enum RealtimeBrowserShortcutProfile: Sendable, Equatable {
    case firefox
    case opera
    case standard

    static func resolve(
        bundleIdentifier: String
    ) -> RealtimeBrowserShortcutProfile? {
        if matches(
            bundleIdentifier,
            families: [
                "org.mozilla.firefox",
                "org.mozilla.firefoxdeveloperedition",
                "org.mozilla.nightly",
            ]
        ) {
            return .firefox
        }
        if matches(
            bundleIdentifier,
            families: [
                "com.operasoftware.opera",
                "com.operasoftware.operadeveloper",
                "com.operasoftware.operanext",
                "com.operasoftware.operagx",
            ]
        ) {
            return .opera
        }
        if matches(
            bundleIdentifier,
            families: [
                "com.apple.safari",
                "com.apple.safaritechnologypreview",
                "com.google.chrome",
                "org.chromium.chromium",
                "com.microsoft.edgemac",
                "com.brave.browser",
                "company.thebrowser.browser",
                "com.vivaldi.vivaldi",
            ]
        ) {
            return .standard
        }
        return nil
    }

    private static func matches(
        _ bundleIdentifier: String,
        families: [String]
    ) -> Bool {
        let identifier = bundleIdentifier.lowercased()
        return families.contains { family in
            identifier == family || identifier.hasPrefix(family + ".")
        }
    }
}

enum RealtimeBrowserCommandShortcut {
    static func key(
        for command: BrowserCommand,
        bundleIdentifier: String
    ) throws -> String {
        switch command {
        case .newTab:
            "command+t"
        case .newWindow:
            "command+n"
        case .newPrivateWindow:
            try privateWindowKey(bundleIdentifier: bundleIdentifier)
        case .closeTab:
            "command+w"
        case .back:
            isOperaFamily(bundleIdentifier)
                ? "command+left"
                : "command+["
        case .forward:
            isOperaFamily(bundleIdentifier)
                ? "command+right"
                : "command+]"
        case .reload:
            "command+r"
        }
    }

    private static func privateWindowKey(
        bundleIdentifier: String
    ) throws -> String {
        switch RealtimeBrowserShortcutProfile.resolve(
            bundleIdentifier: bundleIdentifier
        ) {
        case .firefox:
            return "command+shift+p"
        case .opera, .standard:
            return "command+shift+n"
        case nil:
            throw RealtimeDirectHandlerError
                .unsupportedPrivateWindowShortcut(bundleIdentifier)
        }
    }

    private static func isOperaFamily(_ bundleIdentifier: String) -> Bool {
        RealtimeBrowserShortcutProfile.resolve(
            bundleIdentifier: bundleIdentifier
        ) == .opera
    }
}

public struct SystemRealtimeBrowserCommandHandler:
    RealtimeBrowserCommandHandling
{
    private let workspace: any RealtimeWebWorkspaceServicing
    private let foregroundService: any AppForegroundServicing
    private let runtimeInspector: any RealtimeBrowserRuntimeInspecting
    private let keyPressService: any TargetedKeyPressServicing
    private let windowCreationWaiter:
        any RealtimeBrowserWindowCreationWaiting

    public init() {
        self.init(
            workspace: NSWorkspaceWebService(),
            foregroundService: SystemAppForegroundService(),
            runtimeInspector: NSWorkspaceRealtimeBrowserRuntimeInspector(),
            keyPressService: SystemTargetedKeyPressService(),
            windowCreationWaiter: RealtimeBrowserWindowCreationWaiter()
        )
    }

    init(
        workspace: any RealtimeWebWorkspaceServicing,
        foregroundService: any AppForegroundServicing,
        runtimeInspector: any RealtimeBrowserRuntimeInspecting,
        keyPressService: any TargetedKeyPressServicing,
        windowCreationWaiter:
            any RealtimeBrowserWindowCreationWaiting =
                RealtimeBrowserWindowCreationWaiter()
    ) {
        self.workspace = workspace
        self.foregroundService = foregroundService
        self.runtimeInspector = runtimeInspector
        self.keyPressService = keyPressService
        self.windowCreationWaiter = windowCreationWaiter
    }

    public func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        guard arguments.windowID == nil else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        try Task.checkCancellation()
        let selection = try await selectedTarget(
            arguments,
            application: application
        )
        let key = try RealtimeBrowserCommandShortcut.key(
            for: arguments.command,
            bundleIdentifier: selection.application.entry.bundleID
        )

        var creationDispatched = false
        do {
            if let processIdentifier = selection.processIdentifier {
                try Task.checkCancellation()
                let runningApplication = try await foregroundService.activate(
                    processIdentifier: processIdentifier,
                    expectedBundleIdentifier: selection.application.entry.bundleID
                )
                try Task.checkCancellation()
                let baseline = arguments.command == .newWindow
                    || arguments.command == .newPrivateWindow
                    ? windowCreationWaiter.usableWindowIDs(
                        processIdentifier: runningApplication.pid
                    )
                    : []
                creationDispatched = arguments.command.createsBrowserUI
                try postKey(
                    key,
                    processIdentifier: runningApplication.pid,
                    applicationName: selection.application.entry.name
                )
                let createdWindowID: CGWindowID?
                if arguments.command == .newWindow
                    || arguments.command == .newPrivateWindow
                {
                    createdWindowID = try await windowCreationWaiter
                        .waitForNewWindow(
                            processIdentifier: runningApplication.pid,
                            excluding: baseline
                        )
                } else {
                    createdWindowID = windowCreationWaiter.focusedWindowID(
                        processIdentifier: runningApplication.pid
                    )
                }
                return completedResult(
                    command: arguments.command,
                    application: selection.application,
                    windowID: createdWindowID
                )
            }

            guard arguments.command.createsBrowserUI else {
                throw RealtimeDirectHandlerError.browserNotRunning(
                    selection.application.entry.name
                )
            }

            try Task.checkCancellation()
            let runningApplication: RunningAppDescriptor
            do {
                creationDispatched = true
                runningApplication = try await foregroundService.openOrActivate(
                    bundleIdentifier: selection.application.entry.bundleID
                )
            } catch is CancellationError {
                throw CancellationError()
            } catch let error as AppForegroundError {
                throw error
            } catch ComputerUseError.permissionDenied(let diagnostic) {
                throw ComputerUseError.permissionDenied(diagnostic)
            } catch {
                throw RealtimeDirectHandlerError.browserLaunchFailed(
                    selection.application.entry.name
                )
            }
            try Task.checkCancellation()
            let createdWindowID: CGWindowID?
            if arguments.command == .newPrivateWindow {
                _ = try await windowCreationWaiter.waitForStartupWindow(
                    processIdentifier: runningApplication.pid
                )
                let baseline = windowCreationWaiter.usableWindowIDs(
                    processIdentifier: runningApplication.pid
                )
                creationDispatched = arguments.command.createsBrowserUI
                try postKey(
                    key,
                    processIdentifier: runningApplication.pid,
                    applicationName: selection.application.entry.name
                )
                createdWindowID = try await windowCreationWaiter.waitForNewWindow(
                    processIdentifier: runningApplication.pid,
                    excluding: baseline
                )
            } else if arguments.command == .newWindow {
                createdWindowID = try await windowCreationWaiter
                    .waitForStartupWindow(
                        processIdentifier: runningApplication.pid
                    )
            } else {
                createdWindowID = try? await windowCreationWaiter
                    .waitForStartupWindow(
                        processIdentifier: runningApplication.pid
                    )
            }
            return completedResult(
                command: arguments.command,
                application: selection.application,
                windowID: createdWindowID
            )
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            guard creationDispatched else { throw error }
            throw BrowserNavigationFailure(underlying: error, receipt: BrowserNavigationReceipt(
                phase: .creating, navigationObserved: false, windowID: nil,
                creationDispatched: true, writeDispatched: false,
                submissionDispatched: false, diagnostic: nil
            ))
        }
    }

    private func selectedTarget(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> (
        application: RealtimeResolvedApplication,
        processIdentifier: pid_t?
    ) {
        if let bundleIdentifier = arguments.bundleID {
            guard let application,
                  application.entry.bundleID.caseInsensitiveCompare(
                      bundleIdentifier
                  ) == .orderedSame
            else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            guard await RealtimeBrowserApplicationCapability.supports(
                application,
                workspace: workspace
            ) else {
                throw RealtimeDirectHandlerError
                    .selectedApplicationCannotHandleURL
            }
            let running = await runtimeInspector.runningApplication(
                bundleIdentifier: application.entry.bundleID
            )
            return (application, running?.processIdentifier)
        }

        guard application == nil else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        if let frontmost = await runtimeInspector.frontmostApplication(),
           await RealtimeBrowserApplicationCapability.supports(
               frontmost.application,
               workspace: workspace
           )
        {
            return (
                frontmost.application,
                frontmost.processIdentifier
            )
        }

        guard arguments.command.createsBrowserUI else {
            throw RealtimeDirectHandlerError.noActiveWebBrowser
        }
        guard let defaultApplication =
            await RealtimeBrowserApplicationCapability.defaultApplication(
                workspace: workspace
            )
        else {
            throw RealtimeDirectHandlerError.noDefaultWebHandler
        }
        let running = await runtimeInspector.runningApplication(
            bundleIdentifier: defaultApplication.entry.bundleID
        )
        return (defaultApplication, running?.processIdentifier)
    }

    private func postKey(
        _ key: String,
        processIdentifier: pid_t,
        applicationName: String
    ) throws {
        do {
            try keyPressService.pressKey(
                key,
                processIdentifier: processIdentifier
            )
        } catch is CancellationError {
            throw CancellationError()
        } catch let error as ComputerUseError {
            switch error {
            case .permissionDenied, .appNotFound:
                throw error
            default:
                throw RealtimeDirectHandlerError
                    .browserCommandDispatchFailed(applicationName)
            }
        } catch {
            throw RealtimeDirectHandlerError
                .browserCommandDispatchFailed(applicationName)
        }
    }

    private func completedResult(
        command: BrowserCommand,
        application: RealtimeResolvedApplication,
        windowID: CGWindowID?
    ) -> BrowserActionResult {
        let applicationName = application.entry.name
        let message: String
        switch command {
        case .newTab:
            message = "Requested a new tab in \(applicationName)."
        case .newWindow:
            message = "Requested a new window in \(applicationName)."
        case .newPrivateWindow:
            message = "Requested a new private window in \(applicationName)."
        case .closeTab:
            message = "Sent the close-tab command to \(applicationName)."
        case .back:
            message = "Sent the back command to \(applicationName)."
        case .forward:
            message = "Sent the forward command to \(applicationName)."
        case .reload:
            message = "Sent the reload command to \(applicationName)."
        }
        return BrowserActionResult(
            state: .completed,
            message: message,
            bundleID: windowID == nil
                ? nil
                : application.entry.bundleID,
            windowID: windowID
        )
    }
}

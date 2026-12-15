import AppKit
import Darwin
import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeBrowserCommandHandlerTests {
    @Test func directBrowserInteractionTargetsTheResolvedRunningPID()
        async throws
    {
        let safari = browserApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: nil,
            running: [runtimeTarget(safari, pid: 41)]
        )
        let keys = BrowserCommandKeyPressService()
        let controller = ComputerUseBrowserInteractionController(
            service: ComputerUseService(),
            runtimeInspector: runtime,
            keyPressService: keys
        )

        try await controller.pressKey(
            bundleIdentifier: "COM.APPLE.SAFARI",
            key: "command+l"
        )

        #expect(keys.records() == [
            BrowserCommandKeyRecord(key: "command+l", pid: 41),
        ])
    }

    @Test func directBrowserInteractionRejectsAMissingRunningTarget() async {
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: nil,
            running: []
        )
        let keys = BrowserCommandKeyPressService()
        let controller = ComputerUseBrowserInteractionController(
            service: ComputerUseService(),
            runtimeInspector: runtime,
            keyPressService: keys
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await controller.pressKey(
                bundleIdentifier: "com.apple.Safari",
                key: "command+l"
            )
        }
        #expect(keys.records().isEmpty)
    }

    @Test func legacyCommandHandlerRejectsExactWindowSelectorsBeforeEffects()
        async
    {
        let safari = browserApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let workspace = BrowserCommandWorkspace(
            supported: [safari],
            defaultApplication: safari
        )
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(safari, pid: 41)
        )
        let foreground = BrowserCommandForegroundService(pid: 41)
        let keys = BrowserCommandKeyPressService()

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await commandHandler(
                workspace: workspace,
                runtime: runtime,
                foreground: foreground,
                keys: keys
            ).performBrowserCommand(
                BrowserCommandArguments(
                    command: .reload,
                    bundleID: safari.entry.bundleID,
                    windowID: 42
                ),
                application: safari
            )
        }

        #expect(await workspace.defaultRequestCount() == 0)
        #expect(await runtime.frontmostRequestCount() == 0)
        #expect(await foreground.bundleIDs().isEmpty)
        #expect(await foreground.activations().isEmpty)
        #expect(keys.records().isEmpty)
    }

    @Test func shortcutProfilesAreExactAndCaseInsensitive() throws {
        let safari = "com.apple.Safari"
        #expect(try shortcut(.newTab, safari) == "command+t")
        #expect(try shortcut(.newWindow, safari) == "command+n")
        #expect(try shortcut(.closeTab, safari) == "command+w")
        #expect(try shortcut(.back, safari) == "command+[")
        #expect(try shortcut(.forward, safari) == "command+]")
        #expect(try shortcut(.reload, safari) == "command+r")

        for bundleID in [
            "org.mozilla.firefox",
            "ORG.MOZILLA.FIREFOXDEVELOPEREDITION",
            "org.mozilla.nightly",
        ] {
            #expect(
                try shortcut(.newPrivateWindow, bundleID)
                    == "command+shift+p"
            )
        }

        for bundleID in [
            "com.apple.Safari",
            "com.apple.SafariTechnologyPreview",
            "COM.GOOGLE.CHROME.CANARY",
            "org.chromium.Chromium",
            "com.microsoft.edgemac.Dev",
            "com.brave.Browser.beta",
            "company.thebrowser.Browser",
            "com.operasoftware.OperaDeveloper",
            "com.operasoftware.Opera.Developer",
            "com.vivaldi.Vivaldi",
        ] {
            #expect(
                try shortcut(.newPrivateWindow, bundleID)
                    == "command+shift+n"
            )
        }

        #expect(
            try shortcut(.back, "COM.OPERASOFTWARE.OPERA.DEVELOPER")
                == "command+left"
        )
        #expect(
            try shortcut(.forward, "com.operasoftware.Opera")
                == "command+right"
        )
        #expect(throws: RealtimeDirectHandlerError.self) {
            try shortcut(.newPrivateWindow, "org.example.Browser")
        }
    }

    @Test func operaGXUsesTheOperaShortcutProfile() throws {
        let bundleIdentifier = "com.operasoftware.OperaGX"

        #expect(
            try shortcut(.newPrivateWindow, bundleIdentifier)
                == "command+shift+n"
        )
        #expect(try shortcut(.back, bundleIdentifier) == "command+left")
        #expect(try shortcut(.forward, bundleIdentifier) == "command+right")
    }

    @Test func explicitBrowserWinsAndRunningTargetReceivesOneCommand()
        async throws
    {
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        let firefox = browserApplication(name: "Firefox", bundleID: "org.mozilla.firefox")
        let workspace = BrowserCommandWorkspace(
            supported: [safari, firefox],
            defaultApplication: safari
        )
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(safari, pid: 11),
            running: [runtimeTarget(firefox, pid: 22)]
        )
        let foreground = BrowserCommandForegroundService(pid: 33)
        let keys = BrowserCommandKeyPressService()
        let handler = commandHandler(
            workspace: workspace,
            runtime: runtime,
            foreground: foreground,
            keys: keys
        )

        let result = try await handler.performBrowserCommand(
            BrowserCommandArguments(
                command: .reload,
                bundleID: "ORG.MOZILLA.FIREFOX"
            ),
            application: firefox
        )

        #expect(result == BrowserActionResult(
            state: .completed,
            message: "Sent the reload command to Firefox."
        ))
        #expect(keys.records() == [
            BrowserCommandKeyRecord(key: "command+r", pid: 22),
        ])
        #expect(await runtime.frontmostRequestCount() == 0)
        #expect(await foreground.bundleIDs() == [])
        #expect(await foreground.activations() == [
            BrowserCommandActivationRecord(
                pid: 22,
                bundleID: "org.mozilla.firefox"
            ),
        ])
    }

    @Test func activeVerifiedBrowserIsPreferredOverTheDefault() async throws {
        let chrome = browserApplication(name: "Chrome", bundleID: "com.google.Chrome")
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        let workspace = BrowserCommandWorkspace(
            supported: [chrome, safari],
            defaultApplication: safari
        )
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(chrome, pid: 44)
        )
        let foreground = BrowserCommandForegroundService(pid: 55)
        let keys = BrowserCommandKeyPressService()
        let handler = commandHandler(
            workspace: workspace,
            runtime: runtime,
            foreground: foreground,
            keys: keys
        )

        let result = try await handler.performBrowserCommand(
            BrowserCommandArguments(command: .newTab),
            application: nil
        )

        #expect(result.message == "Requested a new tab in Chrome.")
        #expect(keys.records() == [
            BrowserCommandKeyRecord(key: "command+t", pid: 44),
        ])
        #expect(await workspace.defaultRequestCount() == 0)
        #expect(await foreground.bundleIDs() == [])
        #expect(await foreground.activations() == [
            BrowserCommandActivationRecord(
                pid: 44,
                bundleID: "com.google.Chrome"
            ),
        ])
    }

    @Test func onlyCreationCommandsFallBackToTheDefaultBrowser() async throws {
        let notes = browserApplication(name: "Notes", bundleID: "com.apple.Notes")
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        let workspace = BrowserCommandWorkspace(
            supported: [notes, safari],
            defaultApplication: safari
        )
        let runtime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(notes, pid: 60),
            running: [runtimeTarget(safari, pid: 61)]
        )
        let foreground = BrowserCommandForegroundService(pid: 62)
        let keys = BrowserCommandKeyPressService()
        let handler = commandHandler(
            workspace: workspace,
            runtime: runtime,
            foreground: foreground,
            keys: keys
        )

        let created = try await handler.performBrowserCommand(
            BrowserCommandArguments(command: .newWindow),
            application: nil
        )
        #expect(created.message == "Requested a new window in Safari.")
        #expect(created.bundleID == "com.apple.Safari")
        #expect(created.windowID == 902)
        #expect(keys.records() == [
            BrowserCommandKeyRecord(key: "command+n", pid: 61),
        ])

        do {
            _ = try await handler.performBrowserCommand(
                BrowserCommandArguments(command: .back),
                application: nil
            )
            Issue.record("Expected a current-tab action to reject fallback.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .noActiveWebBrowser)
        }
        #expect(keys.records().count == 1)
        #expect(await foreground.bundleIDs() == [])
        #expect(await foreground.activations() == [
            BrowserCommandActivationRecord(
                pid: 61,
                bundleID: "com.apple.Safari"
            ),
        ])
    }

    @Test func everyRunningCommandActivatesTheSelectedPIDBeforeDispatch()
        async throws
    {
        let safari = browserApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )

        for (offset, command) in BrowserCommand.allCases.enumerated() {
            let pid = pid_t(200 + offset)
            let trace = BrowserCommandExecutionTrace()
            let foreground = BrowserCommandForegroundService(
                pid: 999,
                trace: trace
            )
            let keys = BrowserCommandKeyPressService(trace: trace)
            let handler = commandHandler(
                workspace: BrowserCommandWorkspace(
                    supported: [safari],
                    defaultApplication: safari
                ),
                runtime: BrowserCommandRuntimeInspector(
                    frontmost: nil,
                    running: [runtimeTarget(safari, pid: pid)]
                ),
                foreground: foreground,
                keys: keys
            )

            _ = try await handler.performBrowserCommand(
                BrowserCommandArguments(
                    command: command,
                    bundleID: safari.entry.bundleID
                ),
                application: safari
            )

            let key = try shortcut(command, safari.entry.bundleID)
            #expect(await foreground.bundleIDs().isEmpty)
            #expect(await foreground.activations() == [
                BrowserCommandActivationRecord(
                    pid: pid,
                    bundleID: safari.entry.bundleID
                ),
            ])
            #expect(keys.records() == [
                BrowserCommandKeyRecord(key: key, pid: pid),
            ])
            #expect(trace.events() == [
                .activate(pid: pid, bundleID: safari.entry.bundleID),
                .pressKey(key: key, pid: pid),
            ])
        }
    }

    @Test func coldTabAndWindowUseTheLaunchWithoutAnExtraShortcut()
        async throws
    {
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        for command in [BrowserCommand.newTab, .newWindow] {
            let workspace = BrowserCommandWorkspace(
                supported: [safari],
                defaultApplication: safari
            )
            let runtime = BrowserCommandRuntimeInspector(frontmost: nil)
            let foreground = BrowserCommandForegroundService(pid: 70)
            let keys = BrowserCommandKeyPressService()
            let handler = commandHandler(
                workspace: workspace,
                runtime: runtime,
                foreground: foreground,
                keys: keys
            )

            _ = try await handler.performBrowserCommand(
                BrowserCommandArguments(command: command),
                application: nil
            )

            #expect(await foreground.bundleIDs() == ["com.apple.Safari"])
            #expect(await foreground.activations().isEmpty)
            #expect(keys.records().isEmpty)
        }
    }

    @Test func coldPrivateWindowLaunchesThenPostsExactlyOnce() async throws {
        let firefox = browserApplication(name: "Firefox", bundleID: "org.mozilla.firefox")
        let workspace = BrowserCommandWorkspace(
            supported: [firefox],
            defaultApplication: firefox
        )
        let runtime = BrowserCommandRuntimeInspector(frontmost: nil)
        let foreground = BrowserCommandForegroundService(pid: 81)
        let keys = BrowserCommandKeyPressService()
        let handler = commandHandler(
            workspace: workspace,
            runtime: runtime,
            foreground: foreground,
            keys: keys
        )

        let result = try await handler.performBrowserCommand(
            BrowserCommandArguments(command: .newPrivateWindow),
            application: nil
        )

        #expect(result.message == "Requested a new private window in Firefox.")
        #expect(result.bundleID == "org.mozilla.firefox")
        #expect(result.windowID == 902)
        #expect(await foreground.bundleIDs() == ["org.mozilla.firefox"])
        #expect(await foreground.activations().isEmpty)
        #expect(keys.records() == [
            BrowserCommandKeyRecord(key: "command+shift+p", pid: 81),
        ])
    }

    @Test func nonBrowserWebHandlerIsRejectedBeforeCommands()
        async throws
    {
        let custom = browserApplication(
            name: "Custom Browser",
            bundleID: "org.example.Browser"
        )
        let workspace = BrowserCommandWorkspace(
            supported: [custom],
            defaultApplication: custom
        )
        let runtime = BrowserCommandRuntimeInspector(frontmost: nil)
        let foreground = BrowserCommandForegroundService(pid: 90)
        let keys = BrowserCommandKeyPressService()
        let handler = commandHandler(
            workspace: workspace,
            runtime: runtime,
            foreground: foreground,
            keys: keys
        )

        do {
            _ = try await handler.performBrowserCommand(
                BrowserCommandArguments(
                    command: .closeTab,
                    bundleID: custom.entry.bundleID
                ),
                application: custom
            )
            Issue.record("Expected non-browser rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .selectedApplicationCannotHandleURL)
        }

        do {
            _ = try await handler.performBrowserCommand(
                BrowserCommandArguments(
                    command: .newPrivateWindow,
                    bundleID: custom.entry.bundleID
                ),
                application: custom
            )
            Issue.record("Expected non-browser rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .selectedApplicationCannotHandleURL)
        }
        #expect(await foreground.bundleIDs() == [])
        #expect(await foreground.activations().isEmpty)
        #expect(keys.records().isEmpty)
    }

    @Test func permissionAndCancellationFailuresAreNotReportedAsSuccess()
        async throws
    {
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        let workspace = BrowserCommandWorkspace(
            supported: [safari],
            defaultApplication: safari
        )
        let runningRuntime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(safari, pid: 101)
        )
        let deniedKeys = BrowserCommandKeyPressService(
            error: ComputerUseError.permissionDenied("denied")
        )
        let deniedHandler = commandHandler(
            workspace: workspace,
            runtime: runningRuntime,
            foreground: BrowserCommandForegroundService(pid: 102),
            keys: deniedKeys
        )
        await #expect(throws: ComputerUseError.self) {
            try await deniedHandler.performBrowserCommand(
                BrowserCommandArguments(command: .reload),
                application: nil
            )
        }

        let coldRuntime = BrowserCommandRuntimeInspector(frontmost: nil)
        let cancelledHandler = SystemRealtimeBrowserCommandHandler(
            workspace: workspace,
            foregroundService: CancellingBrowserCommandForegroundService(),
            runtimeInspector: coldRuntime,
            keyPressService: BrowserCommandKeyPressService()
        )
        await #expect(throws: CancellationError.self) {
            try await cancelledHandler.performBrowserCommand(
                BrowserCommandArguments(command: .newTab),
                application: nil
            )
        }
    }

    @Test func launchAndDispatchFailuresRemainDistinct() async throws {
        let safari = browserApplication(name: "Safari", bundleID: "com.apple.Safari")
        let workspace = BrowserCommandWorkspace(
            supported: [safari],
            defaultApplication: safari
        )
        let runningRuntime = BrowserCommandRuntimeInspector(
            frontmost: runtimeTarget(safari, pid: 111)
        )
        let dispatchHandler = commandHandler(
            workspace: workspace,
            runtime: runningRuntime,
            foreground: BrowserCommandForegroundService(pid: 112),
            keys: BrowserCommandKeyPressService(
                error: ComputerUseError.stateUnavailable("dispatch failed")
            )
        )
        do {
            _ = try await dispatchHandler.performBrowserCommand(
                BrowserCommandArguments(command: .reload),
                application: nil
            )
            Issue.record("Expected dispatch failure.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserCommandDispatchFailed("Safari"))
        }

        let launchHandler = SystemRealtimeBrowserCommandHandler(
            workspace: workspace,
            foregroundService: FailingBrowserCommandForegroundService(),
            runtimeInspector: BrowserCommandRuntimeInspector(frontmost: nil),
            keyPressService: BrowserCommandKeyPressService()
        )
        do {
            _ = try await launchHandler.performBrowserCommand(
                BrowserCommandArguments(command: .newWindow),
                application: nil
            )
            Issue.record("Expected launch failure.")
        } catch let failure as BrowserNavigationFailure {
            #expect(failure.underlying as? RealtimeDirectHandlerError == .browserLaunchFailed("Safari"))
            #expect(failure.receipt.creationDispatched)
            #expect(!failure.receipt.submissionDispatched)
        }
    }
}

private func shortcut(
    _ command: BrowserCommand,
    _ bundleIdentifier: String
) throws -> String {
    try RealtimeBrowserCommandShortcut.key(
        for: command,
        bundleIdentifier: bundleIdentifier
    )
}

private func commandHandler(
    workspace: BrowserCommandWorkspace,
    runtime: BrowserCommandRuntimeInspector,
    foreground: BrowserCommandForegroundService,
    keys: BrowserCommandKeyPressService
) -> SystemRealtimeBrowserCommandHandler {
    SystemRealtimeBrowserCommandHandler(
        workspace: workspace,
        foregroundService: foreground,
        runtimeInspector: runtime,
        keyPressService: keys,
        windowCreationWaiter: BrowserCommandWindowWaiter()
    )
}

private struct BrowserCommandWindowWaiter:
    RealtimeBrowserWindowCreationWaiting
{
    func usableWindowIDs(
        processIdentifier _: pid_t
    ) -> Set<CGWindowID> {
        [901]
    }

    func waitForNewWindow(
        processIdentifier _: pid_t,
        excluding _: Set<CGWindowID>
    ) async throws -> CGWindowID {
        902
    }

    func waitForStartupWindow(
        processIdentifier _: pid_t
    ) async throws -> CGWindowID {
        901
    }

    func focusedWindowID(
        processIdentifier _: pid_t
    ) -> CGWindowID? {
        nil
    }
}

private func browserApplication(
    name: String,
    bundleID: String
) -> RealtimeResolvedApplication {
    RealtimeResolvedApplication(
        entry: AppCatalogEntry(name: name, bundleID: bundleID),
        applicationURL: URL(fileURLWithPath: "/Applications/\(name).app")
    )
}

private func runtimeTarget(
    _ application: RealtimeResolvedApplication,
    pid: pid_t
) -> RealtimeBrowserRuntimeTarget {
    RealtimeBrowserRuntimeTarget(
        application: application,
        processIdentifier: pid
    )
}

private actor BrowserCommandWorkspace: RealtimeWebWorkspaceServicing {
    private let supportedBundleIDs: Set<String>
    private let preferredApplication: RealtimeResolvedApplication?
    private var defaultRequests = 0
    private var openRequests = 0

    init(
        supported: [RealtimeResolvedApplication],
        defaultApplication: RealtimeResolvedApplication?
    ) {
        supportedBundleIDs = Set(supported.map {
            $0.entry.bundleID.lowercased()
        })
        preferredApplication = defaultApplication
    }

    func defaultApplication(for url: URL) async -> RealtimeResolvedApplication? {
        defaultRequests += 1
        return preferredApplication
    }

    func application(
        _ application: RealtimeResolvedApplication,
        canOpen url: URL
    ) async -> Bool {
        supportedBundleIDs.contains(application.entry.bundleID.lowercased())
    }

    func open(
        _ url: URL,
        with application: RealtimeResolvedApplication?
    ) async throws {
        openRequests += 1
    }

    func defaultRequestCount() -> Int { defaultRequests }
    func openRequestCount() -> Int { openRequests }
}

private actor BrowserCommandRuntimeInspector:
    RealtimeBrowserRuntimeInspecting
{
    private let frontmost: RealtimeBrowserRuntimeTarget?
    private let runningByBundleID: [String: RealtimeBrowserRuntimeTarget]
    private var frontmostRequests = 0

    init(
        frontmost: RealtimeBrowserRuntimeTarget?,
        running: [RealtimeBrowserRuntimeTarget] = []
    ) {
        self.frontmost = frontmost
        runningByBundleID = Dictionary(
            uniqueKeysWithValues: running.map {
                ($0.application.entry.bundleID.lowercased(), $0)
            }
        )
    }

    func frontmostApplication() async -> RealtimeBrowserRuntimeTarget? {
        frontmostRequests += 1
        return frontmost
    }

    func runningApplication(
        bundleIdentifier: String
    ) async -> RealtimeBrowserRuntimeTarget? {
        runningByBundleID[bundleIdentifier.lowercased()]
    }

    func frontmostRequestCount() -> Int { frontmostRequests }
}

private actor BrowserCommandForegroundService: AppForegroundServicing {
    private let pid: pid_t
    private let trace: BrowserCommandExecutionTrace?
    private var requestedBundleIDs: [String] = []
    private var activationRecords: [BrowserCommandActivationRecord] = []

    init(
        pid: pid_t,
        trace: BrowserCommandExecutionTrace? = nil
    ) {
        self.pid = pid
        self.trace = trace
    }

    func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        requestedBundleIDs.append(bundleIdentifier)
        return descriptor(
            bundleIdentifier: bundleIdentifier,
            pid: pid
        )
    }

    func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        let record = BrowserCommandActivationRecord(
            pid: processIdentifier,
            bundleID: expectedBundleIdentifier
        )
        activationRecords.append(record)
        trace?.record(.activate(
            pid: processIdentifier,
            bundleID: expectedBundleIdentifier
        ))
        return descriptor(
            bundleIdentifier: expectedBundleIdentifier,
            pid: processIdentifier
        )
    }

    func bundleIDs() -> [String] { requestedBundleIDs }
    func activations() -> [BrowserCommandActivationRecord] {
        activationRecords
    }

    private func descriptor(
        bundleIdentifier: String,
        pid: pid_t
    ) -> RunningAppDescriptor {
        RunningAppDescriptor(
            name: "Browser",
            bundleIdentifier: bundleIdentifier,
            pid: pid,
            runningApplication: NSRunningApplication.current
        )
    }
}

private struct CancellingBrowserCommandForegroundService:
    AppForegroundServicing
{
    func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        throw CancellationError()
    }

    func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        throw CancellationError()
    }
}

private struct FailingBrowserCommandForegroundService:
    AppForegroundServicing
{
    func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        throw BrowserCommandTestFailure()
    }

    func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        throw BrowserCommandTestFailure()
    }
}

private struct BrowserCommandTestFailure: Error, Sendable {}

private struct BrowserCommandKeyRecord: Sendable, Equatable {
    let key: String
    let pid: pid_t
}

private struct BrowserCommandActivationRecord: Sendable, Equatable {
    let pid: pid_t
    let bundleID: String
}

private enum BrowserCommandExecutionEvent: Sendable, Equatable {
    case activate(pid: pid_t, bundleID: String)
    case pressKey(key: String, pid: pid_t)
}

private final class BrowserCommandExecutionTrace: @unchecked Sendable {
    private let lock = NSLock()
    private var captured: [BrowserCommandExecutionEvent] = []

    func record(_ event: BrowserCommandExecutionEvent) {
        lock.withLock { captured.append(event) }
    }

    func events() -> [BrowserCommandExecutionEvent] {
        lock.withLock { captured }
    }
}

private final class BrowserCommandKeyPressService:
    @unchecked Sendable, TargetedKeyPressServicing
{
    private let lock = NSLock()
    private let error: (any Error & Sendable)?
    private let trace: BrowserCommandExecutionTrace?
    private var captured: [BrowserCommandKeyRecord] = []

    init(
        error: (any Error & Sendable)? = nil,
        trace: BrowserCommandExecutionTrace? = nil
    ) {
        self.error = error
        self.trace = trace
    }

    func pressKey(
        _ specification: String,
        processIdentifier: pid_t
    ) throws {
        if let error { throw error }
        trace?.record(.pressKey(
            key: specification,
            pid: processIdentifier
        ))
        lock.withLock {
            captured.append(BrowserCommandKeyRecord(
                key: specification,
                pid: processIdentifier
            ))
        }
    }

    func records() -> [BrowserCommandKeyRecord] {
        lock.withLock { captured }
    }
}

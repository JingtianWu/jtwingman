import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

/// Running the desktop tools.
struct DesktopToolExecutorTests {
    @Test func browserActionPreservesTypedArgumentsAndHandlerResults()
        async throws
    {
        let adapters = RecordingRootToolAdapters(
            openURLResult: OpenURLResult(
                state: .failed,
                message: "URL was not opened."
            )
        )
        let executor = DesktopToolExecutor(
            openURLHandler: adapters,
            searchWebHandler: adapters,
            browserCommandHandler: adapters
        )
        let context = richExecutionContext()
        let openArguments = OpenURLArguments(
            url: "https://example.com/docs",
            bundleID: "com.apple.Safari"
        )

        let openOutcome = try await executor.execute(
            request: .browserAction(.openURL(openArguments)),
            context: context
        )
        #expect(openOutcome == .browserAction(BrowserActionResult(
            state: .failed,
            message: "URL was not opened."
        )))
        var records = await adapters.records()
        #expect(records.openURL == OpenURLAdapterRecord(
            arguments: openArguments,
            application: context.resolvedApplications[1],
            applicationRequirement: .browser
        ))
        #expect(records.openURLCount == 1)

        let searchArguments = SearchWebArguments(query: "swift actors")
        let searchOutcome = try await executor.execute(
            request: .browserAction(.openWebSearch(searchArguments)),
            context: context
        )
        #expect(searchOutcome == .browserAction(BrowserActionResult(
            state: .completed,
            message: "Submitted search."
        )))
        records = await adapters.records()
        #expect(records.searchWeb == SearchWebAdapterRecord(
            arguments: searchArguments,
            application: nil
        ))
        #expect(records.searchWebCount == 1)

        let commandArguments = BrowserCommandArguments(
            command: .closeTab,
            bundleID: "com.apple.Safari"
        )
        let commandOutcome = try await executor.execute(
            request: .browserAction(.command(commandArguments)),
            context: context
        )
        #expect(commandOutcome == .browserAction(BrowserActionResult(
            state: .completed,
            message: "Sent command."
        )))
        records = await adapters.records()
        #expect(records.browserCommand == BrowserCommandAdapterRecord(
            arguments: commandArguments,
            application: context.resolvedApplications[1]
        ))
    }

    @Test func browserActionURLRejectsANonBrowserHandler()
        async throws
    {
        let handlerApplication = executorResolvedApplication(
            name: "Web Handler",
            bundleID: "org.example.WebHandler"
        )
        let executor = DesktopToolExecutor(
            openURLHandler: SystemRealtimeOpenURLHandler(
                workspace: RootWebHandlerWorkspace()
            )
        )
        let context = DesktopToolExecutionContext(resolvedApplications: [handlerApplication]
        )
        let arguments = OpenURLArguments(
            url: "https://example.com",
            bundleID: handlerApplication.entry.bundleID
        )

        let browser = try await executor.execute(
            request: .browserAction(.openURL(arguments)),
            context: context
        )
        #expect(browser == .browserAction(BrowserActionResult(
            state: .failed,
            message: "The selected app is not a verified web browser."
        )))
    }

    @Test func exactWindowBrowserActionBypassesNonExactHandlers()
        async throws
    {
        let adapters = RecordingRootToolAdapters()
        let exact = RecordingExactWindowDispatcher()
        let executor = DesktopToolExecutor(
            openURLHandler: adapters,
            searchWebHandler: adapters,
            browserCommandHandler: adapters,
            exactWindowBrowserActionDispatcher: exact
        )
        let arguments = BrowserActionArguments.openURL(OpenURLArguments(
            url: "https://example.com/private",
            bundleID: "com.apple.Safari",
            windowID: 42
        ))

        let outcome = try await executor.execute(
            request: .browserAction(arguments),
            context: richExecutionContext()
        )

        #expect(outcome == .browserAction(BrowserActionResult(
            state: .completed,
            message: "Exact window.",
            bundleID: "com.apple.Safari",
            windowID: 42
        )))
        #expect(await exact.arguments() == [arguments])
        let records = await adapters.records()
        #expect(records.openURLCount == 0)
        #expect(records.searchWebCount == 0)
        #expect(records.browserCommand == nil)
    }

    @Test func exactWindowFailuresPreserveTheRequestedWindowHandle()
        async throws
    {
        let arguments = BrowserActionArguments.command(
            BrowserCommandArguments(
                command: .reload,
                bundleID: "com.apple.Safari",
                windowID: 42
            )
        )
        let cases: [(
            dispatcher: any RealtimeExactWindowBrowserActionDispatching,
            message: String
        )] = [
            (
                FailingExactWindowDispatcher(failure: .permission),
                "Accessibility permission is required to operate an exact browser window."
            ),
            (
                FailingExactWindowDispatcher(failure: .interaction),
                "The selected browser window could not be verified or operated."
            ),
        ]

        for testCase in cases {
            let executor = DesktopToolExecutor(
                exactWindowBrowserActionDispatcher: testCase.dispatcher
            )
            let outcome = try await executor.execute(
                request: .browserAction(arguments),
                context: richExecutionContext()
            )

            #expect(outcome == .browserAction(BrowserActionResult(
                state: .failed,
                message: testCase.message,
                bundleID: "com.apple.Safari",
                windowID: 42
            )))
        }
    }

    @Test func browserCommandFailuresAreSpecificAndCancellationPropagates()
        async throws
    {
        let context = richExecutionContext()
        let arguments = BrowserCommandArguments(
            command: .newPrivateWindow,
            bundleID: "com.apple.Safari"
        )
        let cases: [(any Error & Sendable, String)] = [
            (
                ComputerUseError.permissionDenied(
                    "Accessibility permission is required. diagnostic"
                ),
                "Accessibility permission is required to send browser commands."
            ),
            (
                RealtimeDirectHandlerError.noActiveWebBrowser,
                "No active web browser is available for that action."
            ),
            (
                RealtimeDirectHandlerError.browserNotRunning("Safari"),
                "Safari is not running, so it has no current tab for that action."
            ),
            (
                RealtimeDirectHandlerError
                    .unsupportedPrivateWindowShortcut("org.example.Browser"),
                "The selected browser does not have a verified private-window shortcut."
            ),
            (
                RealtimeDirectHandlerError.browserLaunchFailed("Safari"),
                "Safari could not be launched."
            ),
            (
                AppForegroundError.activationRejected,
                "Safari is running, but the request to bring it to the foreground was rejected."
            ),
            (
                RealtimeDirectHandlerError
                    .browserCommandDispatchFailed("Safari"),
                "The browser command could not be sent to Safari."
            ),
        ]

        for (error, message) in cases {
            let executor = DesktopToolExecutor(
                browserCommandHandler: FailingBrowserCommandHandler(
                    error: error
                )
            )
            let outcome = try await executor.execute(
                request: .browserAction(.command(arguments)),
                context: context
            )
            #expect(outcome == .browserAction(BrowserActionResult(
                state: .failed,
                message: message
            )))
        }

        let cancelled = DesktopToolExecutor(
            browserCommandHandler: FailingBrowserCommandHandler(
                error: CancellationError()
            )
        )
        await #expect(throws: CancellationError.self) {
            try await cancelled.execute(
                request: .browserAction(.command(arguments)),
                context: context
            )
        }
    }

    @Test func cancelledPermissionFailureRemainsCancellation() async throws {
        let handler = PermissionAfterCancellationBrowserCommandHandler()
        let executor = DesktopToolExecutor(
            browserCommandHandler: handler
        )
        let task = Task {
            try await executor.execute(
                request: .browserAction(.command(BrowserCommandArguments(
                    command: .reload,
                    bundleID: "com.apple.Safari"
                ))),
                context: richExecutionContext()
            )
        }

        await handler.waitUntilStarted()
        task.cancel()

        await #expect(throws: CancellationError.self) {
            try await task.value
        }
    }

    @Test func adapterFailuresBecomeUserSafeResults()
        async throws
    {
        let failing = FailingOpenURLHandler()
        let executor = DesktopToolExecutor(openURLHandler: failing)
        let safari = executorResolvedApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let context = DesktopToolExecutionContext(resolvedApplications: [safari]
        )
        let outcome = try await executor.execute(
            request: .browserAction(.openURL(OpenURLArguments(
                url: "https://example.com",
                bundleID: safari.entry.bundleID
            ))),
            context: context
        )
        guard case .browserAction(let result) = outcome else {
            Issue.record("Expected a browser_action result.")
            return
        }
        #expect(result.state == .failed)
        #expect(!result.message.contains("secret diagnostic"))
    }

    @Test func openAppTimeoutsDescribeTheVerifiedHostState() async throws {
        let premiere = executorResolvedApplication(
            name: "Adobe Premiere Pro",
            bundleID: "com.adobe.PremierePro.22"
        )
        let context = DesktopToolExecutionContext(resolvedApplications: [premiere]
        )
        let cases: [(AppForegroundError, String)] = [
            (
                .launchTimedOut,
                "Adobe Premiere Pro did not finish launching before the timeout."
            ),
            (
                .activationRejected,
                "Adobe Premiere Pro is running, but the request to bring it to the foreground was rejected."
            ),
            (
                .activationTimedOut(wasAlreadyRunning: false),
                "Adobe Premiere Pro launched but could not be brought to the foreground."
            ),
            (
                .activationTimedOut(wasAlreadyRunning: true),
                "Adobe Premiere Pro is running but could not be brought to the foreground."
            ),
            (
                .terminatedBeforeActivation,
                "Adobe Premiere Pro quit before it could be brought to the foreground."
            ),
        ]

        for (error, expectedMessage) in cases {
            let executor = DesktopToolExecutor(
                openAppHandler: FailingOpenAppHandler(error: error)
            )
            let outcome = try await executor.execute(
                request: .openApp(OpenAppArguments(
                    bundleID: premiere.entry.bundleID
                )),
                context: context
            )
            #expect(outcome == .openApp(OpenAppResult(
                state: .failed,
                message: expectedMessage
            )))
        }
    }

    @Test func openAppSafetyFailureIsSpecificAndDoesNotLeakDiagnostics()
        async throws
    {
        let onePassword = executorResolvedApplication(
            name: "1Password",
            bundleID: "com.1password.1password"
        )
        let executor = DesktopToolExecutor(
            openAppHandler: PermissionDeniedOpenAppHandler()
        )
        let outcome = try await executor.execute(
            request: .openApp(OpenAppArguments(
                bundleID: onePassword.entry.bundleID
            )),
            context: DesktopToolExecutionContext(resolvedApplications: [onePassword]
            )
        )

        #expect(outcome == .openApp(OpenAppResult(
            state: .failed,
            message: "1Password is unavailable for safety reasons."
        )))
    }

    @Test func closeWindowFailuresUseStableUserSafeMessages() async throws {
        let notes = executorResolvedApplication(
            name: "Notes",
            bundleID: "com.apple.Notes"
        )
        let context = DesktopToolExecutionContext(resolvedApplications: [notes]
        )
        let cases: [(any Error & Sendable, String)] = [
            (
                AppWindowCloseError.noPreferredWindow,
                "No active window could be identified in Notes."
            ),
            (
                AppWindowCloseError.windowNotClosable,
                "The active window in Notes cannot be closed."
            ),
            (
                AppWindowCloseError.closeRejected,
                "The window could not be verified as closed."
            ),
            (
                AppWindowCloseError.closeTimedOut,
                "The window in Notes is still open and may require user attention."
            ),
            (
                ComputerUseError.permissionDenied(
                    "Accessibility permission is required. secret diagnostic"
                ),
                "Accessibility permission is required to close windows."
            ),
            (
                ComputerUseError.permissionDenied("secret safety diagnostic"),
                "Notes is unavailable for safety reasons."
            ),
            (
                ExecutorAdapterTestError("secret diagnostic"),
                "The window could not be verified as closed."
            ),
        ]

        for (error, expectedMessage) in cases {
            let executor = DesktopToolExecutor(
                closeWindowHandler: FailingCloseWindowHandler(error: error)
            )
            let outcome = try await executor.execute(
                request: .closeWindow(CloseWindowArguments(
                    bundleID: notes.entry.bundleID
                )),
                context: context
            )
            #expect(outcome == .closeWindow(CloseWindowResult(
                state: .failed,
                message: expectedMessage
            )))
        }
    }
}

private func richExecutionContext() -> DesktopToolExecutionContext {
    DesktopToolExecutionContext(resolvedApplications: [
        executorResolvedApplication(name: "Notes", bundleID: "com.apple.Notes"),
        executorResolvedApplication(name: "Safari", bundleID: "com.apple.Safari"),
    ])
}

private func emptyExecutionContext() -> DesktopToolExecutionContext {
    DesktopToolExecutionContext(resolvedApplications: [])
}

private actor RecordingExactWindowDispatcher:
    RealtimeExactWindowBrowserActionDispatching
{
    private var captured: [BrowserActionArguments] = []

    func dispatch(
        _ arguments: BrowserActionArguments,
        application _: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        captured.append(arguments)
        return BrowserActionResult(
            state: .completed,
            message: "Exact window.",
            bundleID: "com.apple.Safari",
            windowID: 42
        )
    }

    func arguments() -> [BrowserActionArguments] { captured }
}

private struct FailingExactWindowDispatcher:
    RealtimeExactWindowBrowserActionDispatching
{
    enum Failure: Sendable {
        case permission
        case interaction
    }

    let failure: Failure

    func dispatch(
        _: BrowserActionArguments,
        application _: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        switch failure {
        case .permission:
            throw ComputerUseError.permissionDenied("diagnostic")
        case .interaction:
            throw ExecutorAdapterTestError("diagnostic")
        }
    }
}

private struct OpenAppAdapterRecord: Sendable, Equatable {
    let arguments: OpenAppArguments
    let application: RealtimeResolvedApplication
}


private struct CloseWindowAdapterRecord: Sendable, Equatable {
    let arguments: CloseWindowArguments
    let application: RealtimeResolvedApplication
}


private struct OpenURLAdapterRecord: Sendable, Equatable {
    let arguments: OpenURLArguments
    let application: RealtimeResolvedApplication?
    let applicationRequirement: RealtimeOpenURLApplicationRequirement
}


private struct SearchWebAdapterRecord: Sendable, Equatable {
    let arguments: SearchWebArguments
    let application: RealtimeResolvedApplication?
}


private struct BrowserCommandAdapterRecord: Sendable, Equatable {
    let arguments: BrowserCommandArguments
    let application: RealtimeResolvedApplication?
}


private struct RootToolAdapterRecords: Sendable, Equatable {
    var openApp: OpenAppAdapterRecord?
    var closeWindow: CloseWindowAdapterRecord?
    var openURL: OpenURLAdapterRecord?
    var openURLCount = 0
    var openURLRequirements: [RealtimeOpenURLApplicationRequirement] = []
    var searchWeb: SearchWebAdapterRecord?
    var searchWebCount = 0
    var browserCommand: BrowserCommandAdapterRecord?
}


private actor RecordingRootToolAdapters: RealtimeOpenAppHandling,
    RealtimeCloseWindowHandling, RealtimeOpenURLHandling,
    RealtimeSearchWebHandling, RealtimeBrowserCommandHandling
{
    private var captured = RootToolAdapterRecords()
    private let openURLResult: OpenURLResult
    private let searchWebResult: SearchWebResult

    init(
        openURLResult: OpenURLResult = OpenURLResult(
            state: .completed,
            message: "Opened URL."
        ),
        searchWebResult: SearchWebResult = SearchWebResult(
            state: .completed,
            message: "Submitted search."
        )
    ) {
        self.openURLResult = openURLResult
        self.searchWebResult = searchWebResult
    }

    func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult {
        captured.openApp = OpenAppAdapterRecord(
            arguments: arguments,
            application: application
        )
        return OpenAppResult(state: .completed, message: "Opened.")
    }

    func closeWindow(
        _ arguments: CloseWindowArguments,
        application: RealtimeResolvedApplication
    ) async throws -> CloseWindowResult {
        captured.closeWindow = CloseWindowAdapterRecord(
            arguments: arguments,
            application: application
        )
        return CloseWindowResult(state: .completed, message: "Closed.")
    }

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> OpenURLResult {
        try await openURL(
            arguments,
            application: application,
            applicationRequirement: .registeredHandler
        )
    }

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult {
        captured.openURL = OpenURLAdapterRecord(
            arguments: arguments,
            application: application,
            applicationRequirement: applicationRequirement
        )
        captured.openURLCount += 1
        captured.openURLRequirements.append(applicationRequirement)
        return openURLResult
    }

    func searchWeb(
        _ arguments: SearchWebArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> SearchWebResult {
        captured.searchWeb = SearchWebAdapterRecord(
            arguments: arguments,
            application: application
        )
        captured.searchWebCount += 1
        return searchWebResult
    }

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        captured.browserCommand = BrowserCommandAdapterRecord(
            arguments: arguments,
            application: application
        )
        return BrowserActionResult(
            state: .completed,
            message: "Sent command."
        )
    }






    func records() -> RootToolAdapterRecords {
        captured
    }
}


private struct FailingOpenURLHandler: RealtimeOpenURLHandling {
    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> OpenURLResult {
        throw ExecutorAdapterTestError("secret diagnostic")
    }

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult {
        throw ExecutorAdapterTestError("secret diagnostic")
    }
}


private struct RootWebHandlerWorkspace: RealtimeWebWorkspaceServicing {
    func defaultApplication(
        for _: URL
    ) async -> RealtimeResolvedApplication? {
        nil
    }

    func application(
        _: RealtimeResolvedApplication,
        canOpen _: URL
    ) async -> Bool {
        true
    }

    func open(
        _: URL,
        with _: RealtimeResolvedApplication?
    ) async throws {}
}


private struct FailingBrowserCommandHandler: RealtimeBrowserCommandHandling {
    let error: any Error & Sendable

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        throw error
    }
}


private actor PermissionAfterCancellationBrowserCommandHandler:
    RealtimeBrowserCommandHandling
{
    private var started = false

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        started = true
        while !Task.isCancelled {
            await Task.yield()
        }
        throw ComputerUseError.permissionDenied(
            "Accessibility permission is required. diagnostic"
        )
    }

    func waitUntilStarted() async {
        while !started {
            await Task.yield()
        }
    }
}


private struct FailingOpenAppHandler: RealtimeOpenAppHandling {
    let error: AppForegroundError

    func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult {
        throw error
    }
}


private struct PermissionDeniedOpenAppHandler: RealtimeOpenAppHandling {
    func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult {
        throw ComputerUseError.permissionDenied("secret diagnostic")
    }
}


private struct FailingCloseWindowHandler: RealtimeCloseWindowHandling {
    let error: any Error & Sendable

    func closeWindow(
        _ arguments: CloseWindowArguments,
        application: RealtimeResolvedApplication
    ) async throws -> CloseWindowResult {
        throw error
    }
}


private struct ExecutorAdapterTestError: Error, Sendable {
    let text: String

    init(_ text: String) {
        self.text = text
    }
}


private func executorResolvedApplication(
    name: String,
    bundleID: String
) -> RealtimeResolvedApplication {
    RealtimeResolvedApplication(
        entry: AppCatalogEntry(name: name, bundleID: bundleID),
        applicationURL: URL(
            fileURLWithPath: "/Applications/\(name).app"
        )
    )
}


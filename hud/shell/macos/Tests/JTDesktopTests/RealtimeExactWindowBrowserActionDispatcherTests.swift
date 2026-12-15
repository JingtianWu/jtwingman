import CoreGraphics
import Darwin
import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeExactWindowBrowserActionDispatcherTests {
    @Test func exactWindowRejectsWindowCreationPlacementBeforeInput()
        async
    {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(trace: trace)

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await dispatcher.dispatch(
                .openURL(OpenURLArguments(
                    url: "https://example.com",
                    bundleID: "com.apple.Safari",
                    windowID: 42,
                    openIn: .newWindow
                )),
                application: exactSafari()
            )
        }
        #expect(trace.events().isEmpty)
    }

    @Test func exactURLRunsEntireSequenceUnderOneWindowInputSession()
        async throws
    {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(trace: trace)

        let result = try await dispatcher.dispatch(
            .openURL(OpenURLArguments(
                url: "example.com/path",
                bundleID: "com.apple.Safari",
                windowID: 42
            )),
            application: exactSafari()
        )

        #expect(result.state == .completed)
        #expect(result.bundleID == "com.apple.Safari")
        #expect(result.windowID == 42)
        #expect(trace.events() == [
            .begin(pid: 77, windowID: 42),
            .key("command+t", pid: 77, windowID: 42),
            .key("command+l", pid: 77, windowID: 42),
            .replace("https://example.com/path ", pid: 77, windowID: 42),
            .key("return", pid: 77, windowID: 42),
            .finish,
        ])
    }

    @Test func exactSearchAndNavigationUseTheRequestedWindowIndependently()
        async throws
    {
        let searchTrace = ExactWindowTrace()
        let search = exactDispatcher(trace: searchTrace, windowID: 43)
        _ = try await search.dispatch(
            .openWebSearch(SearchWebArguments(
                query: "  swift actors  ",
                bundleID: "com.apple.Safari",
                windowID: 43
            )),
            application: exactSafari()
        )
        #expect(searchTrace.events() == [
            .begin(pid: 77, windowID: 43),
            .key("command+t", pid: 77, windowID: 43),
            .key("command+l", pid: 77, windowID: 43),
            .replace("swift actors", pid: 77, windowID: 43),
            .key("return", pid: 77, windowID: 43),
            .finish,
        ])

        let reloadTrace = ExactWindowTrace()
        let reload = exactDispatcher(trace: reloadTrace, windowID: 44)
        _ = try await reload.dispatch(
            .command(BrowserCommandArguments(
                command: .reload,
                bundleID: "com.apple.Safari",
                windowID: 44
            )),
            application: exactSafari()
        )
        #expect(reloadTrace.events() == [
            .begin(pid: 77, windowID: 44),
            .key("command+r", pid: 77, windowID: 44),
            .finish,
        ])
    }

    @Test func preparedDestinationUsesTheExistingInitialTab() async throws {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(trace: trace)

        let result = try await dispatcher.dispatchPreparedDestination(
            .openURL(OpenURLArguments(
                url: "example.com/prepared",
                bundleID: "com.apple.Safari",
                windowID: 42,
                openIn: .newPrivateWindow
            )),
            application: exactSafari()
        )

        #expect(result.message == "Opened example.com in a new private window in Safari.")
        #expect(trace.events() == [
            .begin(pid: 77, windowID: 42),
            .key("command+l", pid: 77, windowID: 42),
            .replace("https://example.com/prepared ", pid: 77, windowID: 42),
            .key("return", pid: 77, windowID: 42),
            .finish,
        ])
    }

    @Test func preparedDestinationReplacementFailureDoesNotCreateAnotherTab()
        async throws
    {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(
            trace: trace,
            replacementVerified: false
        )

        let failed = try await dispatcher.dispatchPreparedDestination(
                .openWebSearch(SearchWebArguments(
                    query: "swift actors",
                    bundleID: "com.apple.Safari",
                    windowID: 42,
                    openIn: .newWindow
                )),
                application: exactSafari()
            )
        #expect(failed.state == .failed)
        #expect(trace.events() == [
            .begin(pid: 77, windowID: 42),
            .key("command+l", pid: 77, windowID: 42),
            .replace("swift actors", pid: 77, windowID: 42),
            .finish,
        ])
    }

    @Test func everyExactTabAndNavigationCommandKeepsTheWindowHandle()
        async throws
    {
        let cases: [(BrowserCommand, String)] = [
            (.newTab, "command+t"),
            (.closeTab, "command+w"),
            (.back, "command+["),
            (.forward, "command+]"),
            (.reload, "command+r"),
        ]

        for (command, shortcut) in cases {
            let trace = ExactWindowTrace()
            let dispatcher = exactDispatcher(trace: trace, windowID: 45)
            _ = try await dispatcher.dispatch(
                .command(BrowserCommandArguments(
                    command: command,
                    bundleID: "com.apple.Safari",
                    windowID: 45
                )),
                application: exactSafari()
            )
            #expect(trace.events() == [
                .begin(pid: 77, windowID: 45),
                .key(shortcut, pid: 77, windowID: 45),
                .finish,
            ])
        }
    }

    @Test func staleOrMismatchedWindowFailsBeforeAnyInteraction() async {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(
            trace: trace,
            ownerBundleID: "com.google.Chrome"
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await dispatcher.dispatch(
                .command(BrowserCommandArguments(
                    command: .reload,
                    bundleID: "com.apple.Safari",
                    windowID: 42
                )),
                application: exactSafari()
            )
        }
        #expect(trace.events().isEmpty)

        let offscreenTrace = ExactWindowTrace()
        let offscreen = exactDispatcher(
            trace: offscreenTrace,
            isOnScreen: false
        )
        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await offscreen.dispatch(
                .command(BrowserCommandArguments(
                    command: .reload,
                    bundleID: "com.apple.Safari",
                    windowID: 42
                )),
                application: exactSafari()
            )
        }
        #expect(offscreenTrace.events().isEmpty)
    }

    @Test func registeredWebHandlerIsNotAcceptedAsExactBrowser() async {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(
            trace: trace,
            ownerBundleID: "org.example.WebHandler"
        )
        let application = RealtimeResolvedApplication(
            entry: AppCatalogEntry(
                name: "Web Handler",
                bundleID: "org.example.WebHandler"
            ),
            applicationURL: URL(
                fileURLWithPath: "/Applications/Web Handler.app"
            )
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await dispatcher.dispatch(
                .command(BrowserCommandArguments(
                    command: .reload,
                    bundleID: application.entry.bundleID,
                    windowID: 42
                )),
                application: application
            )
        }
        #expect(trace.events().isEmpty)
    }

    @Test func valueOrCleanupFailureNeverFallsBackToAnotherPath() async throws {
        let valueTrace = ExactWindowTrace()
        let valueFailure = exactDispatcher(
            trace: valueTrace,
            replacementVerified: false
        )
        let failedValue = try await valueFailure.dispatch(
                .openWebSearch(SearchWebArguments(
                    query: "query",
                    bundleID: "com.apple.Safari",
                    windowID: 42
                )),
                application: exactSafari()
            )
        #expect(failedValue.state == .failed)
        #expect(valueTrace.events() == [
            .begin(pid: 77, windowID: 42),
            .key("command+t", pid: 77, windowID: 42),
            .key("command+l", pid: 77, windowID: 42),
            .replace("query", pid: 77, windowID: 42),
            .finish,
        ])

        let cleanupTrace = ExactWindowTrace()
        let cleanupFailure = exactDispatcher(
            trace: cleanupTrace,
            finishFails: true
        )
        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await cleanupFailure.dispatch(
                .command(BrowserCommandArguments(
                    command: .back,
                    bundleID: "com.apple.Safari",
                    windowID: 42
                )),
                application: exactSafari()
            )
        }
        #expect(cleanupTrace.events().last == .finish)
    }

    @Test func successfulActionWaitsForRenderGraceBeforeReturning()
        async throws
    {
        let trace = ExactWindowTrace()
        let dispatcher = exactDispatcher(
            trace: trace,
            postActionSleep: { duration in
                trace.record(.renderGrace(duration))
            }
        )

        _ = try await dispatcher.dispatch(
            .command(BrowserCommandArguments(
                command: .reload,
                bundleID: "com.apple.Safari",
                windowID: 42
            )),
            application: exactSafari()
        )

        #expect(trace.events() == [
            .begin(pid: 77, windowID: 42),
            .key("command+r", pid: 77, windowID: 42),
            .finish,
            .renderGrace(.milliseconds(500)),
        ])
    }
}

private enum ExactWindowEvent: Sendable, Equatable {
    case begin(pid: pid_t, windowID: CGWindowID)
    case key(String, pid: pid_t, windowID: CGWindowID)
    case replace(String, pid: pid_t, windowID: CGWindowID)
    case finish
    case renderGrace(Duration)
}

private final class ExactWindowTrace: @unchecked Sendable {
    private let lock = NSLock()
    private var captured: [ExactWindowEvent] = []

    func record(_ event: ExactWindowEvent) {
        lock.withLock { captured.append(event) }
    }

    func events() -> [ExactWindowEvent] {
        lock.withLock { captured }
    }
}

private final class ExactWindowLease:
    @unchecked Sendable,
    TargetedWindowInputLeasing
{
    let trace: ExactWindowTrace
    let processIdentifier: pid_t
    let windowID: CGWindowID
    let finishFails: Bool
    private let finishLock = NSLock()
    private var finished = false

    init(
        trace: ExactWindowTrace,
        processIdentifier: pid_t,
        windowID: CGWindowID,
        finishFails: Bool
    ) {
        self.trace = trace
        self.processIdentifier = processIdentifier
        self.windowID = windowID
        self.finishFails = finishFails
    }

    func pressKey(_ specification: String) throws {
        trace.record(.key(
            specification,
            pid: processIdentifier,
            windowID: windowID
        ))
    }

    func finish() throws {
        guard finishLock.withLock({ if finished { return false }; finished = true; return true }) else { return }
        trace.record(.finish)
        if finishFails { throw ExactWindowTestError() }
    }
}

private struct ExactWindowInteraction:
    RealtimeExactWindowInteractionControlling
{
    let trace: ExactWindowTrace
    let finishFails: Bool

    func beginInput(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing {
        trace.record(.begin(pid: processIdentifier, windowID: windowID))
        return ExactWindowLease(
            trace: trace,
            processIdentifier: processIdentifier,
            windowID: windowID,
            finishFails: finishFails
        )
    }


}

private struct ExactWindowInspector: ComputerUseWindowInspecting {
    let descriptor: ComputerUseWindowDescriptor

    func usableWindows() -> [ComputerUseWindowDescriptor] { [descriptor] }

    func window(
        windowID: CGWindowID
    ) -> ComputerUseWindowDescriptor? {
        windowID == descriptor.windowID ? descriptor : nil
    }

    func focusedWindow(
        processIdentifier: pid_t
    ) -> ComputerUseWindowDescriptor? {
        processIdentifier == descriptor.ownerProcessIdentifier
            ? descriptor
            : nil
    }
}

private struct ExactWindowWorkspace: RealtimeWebWorkspaceServicing {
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
    ) async throws {
        Issue.record("Exact-window dispatch must not call workspace.open.")
    }
}

private struct ExactWindowTestError: Error {}

private func exactDispatcher(
    trace: ExactWindowTrace,
    windowID: CGWindowID = 42,
    ownerBundleID: String = "com.apple.Safari",
    isOnScreen: Bool = true,
    replacementVerified: Bool = true,
    finishFails: Bool = false,
    postActionSleep: @escaping RealtimeDurationSleep = { _ in }
) -> SystemRealtimeExactWindowBrowserActionDispatcher {
    let window = ComputerUseWindowDescriptor(
        windowID: windowID,
        ownerProcessIdentifier: 77,
        ownerBundleIdentifier: ownerBundleID,
        title: "Window",
        isOnScreen: isOnScreen,
        zOrder: 1
    )
    return SystemRealtimeExactWindowBrowserActionDispatcher(
        workspace: ExactWindowWorkspace(),
        windowInspector: ExactWindowInspector(descriptor: window),
        interaction: ExactWindowInteraction(
            trace: trace,
            finishFails: finishFails
        ),
        navigationIO: { pid, window, send in
            BrowserNavigationTestIO(windowID: window ?? windowID, onKey: send, onWrite: { value in
                trace.record(.replace(value, pid: pid, windowID: window ?? windowID))
                return replacementVerified
            })
        },
        postActionSleep: postActionSleep
    )
}

private func exactSafari() -> RealtimeResolvedApplication {
    RealtimeResolvedApplication(
        entry: AppCatalogEntry(
            name: "Safari",
            bundleID: "com.apple.Safari"
        ),
        applicationURL: URL(fileURLWithPath: "/Applications/Safari.app")
    )
}

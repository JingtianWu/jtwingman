import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeWebSearchDispatcherTests {
    @Test func chromiumReceivesOneExactSemanticSearchArgument() async throws {
        try await assertChromiumArguments(bundleID: "org.chromium.Chromium")
    }

    @Test func googleChromeReceivesOneExactSemanticSearchArgument()
        async throws
    {
        try await assertChromiumArguments(bundleID: "com.google.Chrome")
    }

    @Test func firefoxReceivesSearchFlagAndExactQuery() async throws {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )
        let query = #"  "swift" $HOME `command` café; &  "#

        try await dispatcher.dispatch(
            query: query,
            application: nativeApplication(bundleID: "org.mozilla.firefox")
        )

        #expect(await launcher.events() == [
            .launch(
                executableURL: Bundle.main.executableURL!,
                arguments: ["--search", query]
            ),
        ])
        #expect(await commands.events().isEmpty)
        #expect(await browser.events().isEmpty)
    }

    @Test func nativeLaunchFailureDoesNotUseTheUIFallback() async {
        let launcher = RecordingSearchProcessLauncher(fails: true)
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )

        do {
            try await dispatcher.dispatch(
                query: "swift actors",
                application: nativeApplication(bundleID: "com.google.Chrome")
            )
            Issue.record("Expected native process-launch failure.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserInteractionFailed)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await launcher.events().count == 1)
        #expect(await commands.events().isEmpty)
        #expect(await browser.events().isEmpty)
    }

    @Test func missingNativeExecutableDoesNotUseTheUIFallback() async {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )
        let application = RealtimeResolvedApplication(
            entry: AppCatalogEntry(
                name: "Missing Chrome",
                bundleID: "com.google.Chrome"
            ),
            applicationURL: URL(
                fileURLWithPath: "/Applications/Missing Chrome.app"
            )
        )

        do {
            try await dispatcher.dispatch(
                query: "swift actors",
                application: application
            )
            Issue.record("Expected missing browser executable failure.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserInteractionFailed)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await launcher.events().isEmpty)
        #expect(await commands.events().isEmpty)
        #expect(await browser.events().isEmpty)
    }

    @Test func safariUsesOnlyTheNarrowUICompatibilityPath() async throws {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )
        let query = "  swift structured concurrency  "

        try await dispatcher.dispatch(
            query: query,
            application: fallbackApplication(
                name: "Safari",
                bundleID: "com.apple.Safari"
            )
        )

        #expect(await launcher.events().isEmpty)
        #expect(await commands.events() == [
            .newTab(bundleID: "com.apple.Safari"),
        ])
        #expect(await browser.events() == [
            .pressKey(bundleID: "com.apple.Safari", key: "command+l"),
            .replaceFocusedText(bundleID: "com.apple.Safari", text: query),
            .submitSearch(bundleID: "com.apple.Safari", query: query),
        ])
    }

    @Test func unrecognizedBrowserUsesTheUICompatibilityPath() async throws {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )

        try await dispatcher.dispatch(
            query: "swift actors",
            application: fallbackApplication(
                name: "Unrecognized Browser",
                bundleID: "COM.GOOGLE.CHROME"
            )
        )

        #expect(await launcher.events().isEmpty)
        #expect(await commands.events() == [
            .newTab(bundleID: "COM.GOOGLE.CHROME"),
        ])
        #expect(await browser.events() == [
            .pressKey(bundleID: "COM.GOOGLE.CHROME", key: "command+l"),
            .replaceFocusedText(
                bundleID: "COM.GOOGLE.CHROME",
                text: "swift actors"
            ),
            .submitSearch(
                bundleID: "COM.GOOGLE.CHROME",
                query: "swift actors"
            ),
        ])
    }

    @Test func unverifiedQueryDeliveryFailsBeforeSubmission() async {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController(
            queryDeliveryVerified: false
        )
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )

        do {
            try await dispatcher.dispatch(
                query: "swift actors",
                application: fallbackApplication(
                    name: "Safari",
                    bundleID: "com.apple.Safari"
                )
            )
            Issue.record("Expected unverified query delivery to fail.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserInteractionFailed)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await commands.events() == [
            .newTab(bundleID: "com.apple.Safari"),
        ])
        #expect(await browser.events() == [
            .pressKey(bundleID: "com.apple.Safari", key: "command+l"),
            .replaceFocusedText(
                bundleID: "com.apple.Safari",
                text: "swift actors"
            ),
        ])
    }

    @Test func failedNewTabStopsBeforeAddressFieldPreparation() async {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler(fails: true)
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await dispatcher.dispatch(
                query: "swift actors",
                application: fallbackApplication(
                    name: "Safari",
                    bundleID: "com.apple.Safari"
                )
            )
        }

        #expect(await commands.events() == [
            .newTab(bundleID: "com.apple.Safari"),
        ])
        #expect(await browser.events().isEmpty)
        #expect(await launcher.events().isEmpty)
    }

    @Test func rejectedReturnActionFailsWithoutNavigationPolling() async {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController(
            submissionAccepted: false
        )
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )

        do {
            try await dispatcher.dispatch(
                query: "swift actors",
                application: fallbackApplication(
                    name: "Safari",
                    bundleID: "com.apple.Safari"
                )
            )
            Issue.record("Expected rejected Return action to fail.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserInteractionFailed)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await commands.events() == [
            .newTab(bundleID: "com.apple.Safari"),
        ])
        #expect(await browser.events() == [
            .pressKey(bundleID: "com.apple.Safari", key: "command+l"),
            .replaceFocusedText(
                bundleID: "com.apple.Safari",
                text: "swift actors"
            ),
            .submitSearch(
                bundleID: "com.apple.Safari",
                query: "swift actors"
            ),
        ])
    }

    private func assertChromiumArguments(bundleID: String) async throws {
        let launcher = RecordingSearchProcessLauncher()
        let commands = RecordingSearchBrowserCommandHandler()
        let browser = RecordingSearchBrowserInteractionController()
        let dispatcher = makeDispatcher(
            commands: commands,
            browser: browser,
            launcher: launcher
        )
        let query = #"  "swift" $HOME `command` café; &  "#

        try await dispatcher.dispatch(
            query: query,
            application: nativeApplication(bundleID: bundleID)
        )

        #expect(await launcher.events() == [
            .launch(
                executableURL: Bundle.main.executableURL!,
                arguments: ["? " + query]
            ),
        ])
        #expect(await commands.events().isEmpty)
        #expect(await browser.events().isEmpty)
    }

    private func makeDispatcher(
        commands: RecordingSearchBrowserCommandHandler,
        browser: RecordingSearchBrowserInteractionController,
        launcher: RecordingSearchProcessLauncher
    ) -> SystemRealtimeWebSearchDispatcher {
        SystemRealtimeWebSearchDispatcher(
            browserCommandHandler: commands,
            browser: browser,
            processLauncher: { executableURL, arguments in
                try await launcher.launch(
                    executableURL: executableURL,
                    arguments: arguments
                )
            }
        )
    }

    private func nativeApplication(
        bundleID: String
    ) -> RealtimeResolvedApplication {
        RealtimeResolvedApplication(
            entry: AppCatalogEntry(name: "Browser", bundleID: bundleID),
            applicationURL: Bundle.main.bundleURL
        )
    }

    private func fallbackApplication(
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
}

private enum SearchProcessLaunchEvent: Sendable, Equatable {
    case launch(executableURL: URL, arguments: [String])
}

private actor RecordingSearchProcessLauncher {
    private let fails: Bool
    private var recordedEvents: [SearchProcessLaunchEvent] = []

    init(fails: Bool = false) {
        self.fails = fails
    }

    func launch(executableURL: URL, arguments: [String]) throws {
        recordedEvents.append(.launch(
            executableURL: executableURL,
            arguments: arguments
        ))
        if fails {
            throw SearchProcessLauncherError()
        }
    }

    func events() -> [SearchProcessLaunchEvent] {
        recordedEvents
    }
}

private struct SearchProcessLauncherError: Error, Sendable {}

private enum SearchBrowserCommandEvent: Sendable, Equatable {
    case newTab(bundleID: String)
}

private actor RecordingSearchBrowserCommandHandler:
    RealtimeBrowserCommandHandling
{
    private let fails: Bool
    private var recordedEvents: [SearchBrowserCommandEvent] = []

    init(fails: Bool = false) {
        self.fails = fails
    }

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        guard arguments.command == .newTab,
              let bundleID = arguments.bundleID,
              application?.entry.bundleID == bundleID
        else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        recordedEvents.append(.newTab(bundleID: bundleID))
        if fails {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        return BrowserActionResult(
            state: .completed,
            message: "Prepared a new tab."
        )
    }

    func events() -> [SearchBrowserCommandEvent] {
        recordedEvents
    }
}

private enum SearchBrowserInteractionEvent: Sendable, Equatable {
    case pressKey(bundleID: String, key: String)
    case replaceFocusedText(bundleID: String, text: String)
    case submitSearch(bundleID: String, query: String)
}

private actor RecordingSearchBrowserInteractionController:
    RealtimeBrowserInteractionControlling
{
    private let queryDeliveryVerified: Bool
    private let submissionAccepted: Bool
    private var recordedEvents: [SearchBrowserInteractionEvent] = []

    init(
        queryDeliveryVerified: Bool = true,
        submissionAccepted: Bool = true
    ) {
        self.queryDeliveryVerified = queryDeliveryVerified
        self.submissionAccepted = submissionAccepted
    }

    func pressKey(
        bundleIdentifier: String,
        key: String
    ) async throws {
        recordedEvents.append(.pressKey(
            bundleID: bundleIdentifier,
            key: key
        ))
    }

    func replaceFocusedText(
        bundleIdentifier: String,
        text: String
    ) async throws -> Bool {
        recordedEvents.append(.replaceFocusedText(
            bundleID: bundleIdentifier,
            text: text
        ))
        return queryDeliveryVerified
    }

    func submitSearch(
        bundleIdentifier: String,
        query: String
    ) async throws -> Bool {
        recordedEvents.append(.submitSearch(
            bundleID: bundleIdentifier,
            query: query
        ))
        return submissionAccepted
    }

    func events() -> [SearchBrowserInteractionEvent] {
        recordedEvents
    }
}

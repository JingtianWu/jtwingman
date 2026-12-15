import Foundation
import JTWingmanComputerUse

protocol RealtimeWebSearchDispatching: Sendable {
    func dispatch(
        query: String,
        application: RealtimeResolvedApplication
    ) async throws
}

struct SystemRealtimeWebSearchDispatcher: RealtimeWebSearchDispatching {
    typealias ProcessLauncher = @Sendable (
        _ executableURL: URL,
        _ arguments: [String]
    ) async throws -> Void

    private let browserCommandHandler: any RealtimeBrowserCommandHandling
    private let browser: any RealtimeBrowserInteractionControlling
    private let processLauncher: ProcessLauncher

    init(
        browserCommandHandler: any RealtimeBrowserCommandHandling,
        browser: any RealtimeBrowserInteractionControlling,
        processLauncher: @escaping ProcessLauncher = Self.launchProcess
    ) {
        self.browserCommandHandler = browserCommandHandler
        self.browser = browser
        self.processLauncher = processLauncher
    }

    func dispatch(
        query: String,
        application: RealtimeResolvedApplication
    ) async throws {
        switch application.entry.bundleID {
        case "org.chromium.Chromium", "com.google.Chrome":
            try await launch(
                application: application,
                arguments: ["? " + query]
            )
        case "org.mozilla.firefox":
            try await launch(
                application: application,
                arguments: ["--search", query]
            )
        default:
            try await dispatchWithBrowserUI(
                query: query,
                application: application
            )
        }
    }

    private func launch(
        application: RealtimeResolvedApplication,
        arguments: [String]
    ) async throws {
        guard let executableURL = Bundle(
            url: application.applicationURL
        )?.executableURL else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }

        do {
            try await processLauncher(executableURL, arguments)
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
    }

    private func dispatchWithBrowserUI(
        query: String,
        application: RealtimeResolvedApplication
    ) async throws {
        let bundleID = application.entry.bundleID
        _ = try await browserCommandHandler.performBrowserCommand(
            BrowserCommandArguments(
                command: .newTab,
                bundleID: bundleID
            ),
            application: application
        )
        try await browser.pressKey(
            bundleIdentifier: bundleID,
            key: "command+l"
        )
        guard try await browser.replaceFocusedText(
            bundleIdentifier: bundleID,
            text: query
        ) else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        guard try await browser.submitSearch(
            bundleIdentifier: bundleID,
            query: query
        ) else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
    }

    @Sendable
    private static func launchProcess(
        executableURL: URL,
        arguments: [String]
    ) throws {
        let process = Process()
        process.executableURL = executableURL
        process.arguments = arguments
        try process.run()
    }
}

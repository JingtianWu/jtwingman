import Foundation
import JTWingmanComputerUse
import Testing
import JTWingmanComputerUse
@testable import JTDesktop

struct RealtimePlacedBrowserDestinationHandlerTests {
    @Test func everyPlacementCreatesOneSurfaceThenUsesItsInitialTab()
        async throws
    {
        for placement in BrowserOpenPlacement.allCases {
            let commands = RecordingPlacedCommandHandler()
            let destinations = RecordingPreparedDestinationDispatcher()
            let handler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: commands,
                destinationDispatcher: destinations,
                applicationResolver: { _ in nil }
            )
            let arguments = BrowserActionArguments.openURL(OpenURLArguments(
                url: "example.com/path",
                bundleID: placedSafari.entry.bundleID,
                openIn: placement
            ))

            let result = try await handler.openPlacedDestination(
                arguments,
                application: placedSafari
            )

            #expect(result.state == .completed)
            #expect(await commands.arguments() == [BrowserCommandArguments(
                command: placement.command,
                bundleID: placedSafari.entry.bundleID
            )])
            #expect(await destinations.arguments() == [
                .openURL(OpenURLArguments(
                    url: "https://example.com/path",
                    bundleID: placedSafari.entry.bundleID,
                    windowID: 42,
                    openIn: placement
                )),
            ])
        }
    }

    @Test func everySearchPlacementUsesThePreparedSurface() async throws {
        for placement in BrowserOpenPlacement.allCases {
            let commands = RecordingPlacedCommandHandler()
            let destinations = RecordingPreparedDestinationDispatcher()
            let handler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: commands,
                destinationDispatcher: destinations,
                applicationResolver: { _ in nil }
            )

            _ = try await handler.openPlacedDestination(
                .openWebSearch(SearchWebArguments(
                    query: "  swift actors  ",
                    bundleID: placedSafari.entry.bundleID,
                    openIn: placement
                )),
                application: placedSafari
            )

            #expect(await commands.arguments() == [BrowserCommandArguments(
                command: placement.command,
                bundleID: placedSafari.entry.bundleID
            )])
            #expect(await destinations.arguments() == [
                .openWebSearch(SearchWebArguments(
                    query: "swift actors",
                    bundleID: placedSafari.entry.bundleID,
                    windowID: 42,
                    openIn: placement
                )),
            ])
        }
    }

    @Test func omittedBrowserIsResolvedFromThePreparedCommandResult()
        async throws
    {
        let commands = RecordingPlacedCommandHandler()
        let destinations = RecordingPreparedDestinationDispatcher()
        let handler = SystemRealtimePlacedBrowserDestinationHandler(
            commandHandler: commands,
            destinationDispatcher: destinations,
            applicationResolver: { bundleID in
                bundleID == placedSafari.entry.bundleID ? placedSafari : nil
            }
        )

        _ = try await handler.openPlacedDestination(
            .openWebSearch(SearchWebArguments(
                query: "  swift actors  ",
                openIn: .newWindow
            )),
            application: nil
        )

        #expect(await commands.arguments() == [BrowserCommandArguments(
            command: .newWindow
        )])
        #expect(await destinations.arguments() == [
            .openWebSearch(SearchWebArguments(
                query: "swift actors",
                bundleID: placedSafari.entry.bundleID,
                windowID: 42,
                openIn: .newWindow
            )),
        ])
        #expect(await destinations.applications() == [placedSafari])
    }

    @Test func invalidDestinationsFailBeforeCreatingBrowserUI() async {
        for arguments in [
            BrowserActionArguments.openURL(OpenURLArguments(
                url: "javascript:alert(1)",
                openIn: .newPrivateWindow
            )),
            .openWebSearch(SearchWebArguments(
                query: "   ",
                openIn: .newPrivateWindow
            )),
        ] {
            let commands = RecordingPlacedCommandHandler()
            let destinations = RecordingPreparedDestinationDispatcher()
            let handler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: commands,
                destinationDispatcher: destinations
            )

            await #expect(throws: RealtimeDirectHandlerError.self) {
                try await handler.openPlacedDestination(
                    arguments,
                    application: nil
                )
            }
            #expect(await commands.arguments().isEmpty)
            #expect(await destinations.arguments().isEmpty)
        }
    }

    @Test func missingPreparedWindowStopsBeforeDestinationSubmission()
        async
    {
        let commands = RecordingPlacedCommandHandler(
            result: BrowserActionResult(
                state: .completed,
                message: "No verified window."
            )
        )
        let destinations = RecordingPreparedDestinationDispatcher()
        let handler = SystemRealtimePlacedBrowserDestinationHandler(
            commandHandler: commands,
            destinationDispatcher: destinations
        )

        do {
            _ = try await handler.openPlacedDestination(
                .openURL(OpenURLArguments(
                    url: "https://example.com",
                    openIn: .newTab
                )),
                application: nil
            )
            Issue.record("Expected missing prepared window failure.")
        } catch let failure as BrowserNavigationFailure {
            #expect(failure.underlying as? RealtimeDirectHandlerError == .browserInteractionFailed)
            #expect(failure.receipt.creationDispatched)
            #expect(!failure.receipt.writeDispatched)
            #expect(!failure.receipt.submissionDispatched)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
        #expect(await commands.arguments().count == 1)
        #expect(await destinations.arguments().isEmpty)
    }

    @Test func commandPermissionAndCancellationFailuresNeverSubmitDestination()
        async
    {
        for failure in PlacedCommandFailure.allCases {
            let commands = FailingPlacedCommandHandler(failure: failure)
            let destinations = RecordingPreparedDestinationDispatcher()
            let handler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: commands,
                destinationDispatcher: destinations
            )

            do {
                _ = try await handler.openPlacedDestination(
                    .openURL(OpenURLArguments(
                        url: "https://example.com",
                        openIn: .newPrivateWindow
                    )),
                    application: nil
                )
                Issue.record("Expected the command failure to propagate.")
            } catch {
                switch failure {
                case .command:
                    #expect(error as? RealtimeDirectHandlerError
                        == .browserInteractionFailed)
                case .permission:
                    #expect(error is ComputerUseError)
                case .cancellation:
                    #expect(error is CancellationError)
                }
            }

            #expect(await commands.arguments().count == 1)
            #expect(await destinations.arguments().isEmpty)
        }
    }

    @Test func rootExecutorRoutesOnlyExplicitPlacementToPlacedHandler()
        async throws
    {
        let placed = RecordingPlacedBrowserDestinationHandler()
        let executor = DesktopToolExecutor(
            placedBrowserDestinationHandler: placed
        )
        let arguments = BrowserActionArguments.openWebSearch(
            SearchWebArguments(
                query: "continuity",
                openIn: .newPrivateWindow
            )
        )

        let outcome = try await executor.execute(
            request: .browserAction(arguments),
            context: DesktopToolExecutionContext(resolvedApplications: []
            )
        )

        #expect(await placed.arguments() == [arguments])
        #expect(outcome == .browserAction(BrowserActionResult(
            state: .completed,
            message: "Placed destination.",
            bundleID: placedSafari.entry.bundleID,
            windowID: 42
        )))
    }

    @Test func rootExecutorDistinguishesAccessibilityAndSafetyDenials()
        async throws
    {
        let cases: [(any Error & Sendable, String)] = [
            (
                ComputerUseError.permissionDenied(
                    "Accessibility permission is required. secret diagnostic"
                ),
                "Accessibility permission is required to open the destination in the requested browser surface."
            ),
            (
                ComputerUseError.permissionDenied(
                    "JTWingman cannot use this app for safety reasons."
                ),
                "The selected browser is unavailable for safety reasons."
            ),
        ]
        let arguments = BrowserActionArguments.openURL(OpenURLArguments(
            url: "https://example.com",
            openIn: .newPrivateWindow
        ))

        for (error, expectedMessage) in cases {
            let executor = DesktopToolExecutor(
                placedBrowserDestinationHandler:
                    FailingPlacedBrowserDestinationHandler(error: error)
            )
            let outcome = try await executor.execute(
                request: .browserAction(arguments),
                context: DesktopToolExecutionContext(resolvedApplications: []
                )
            )

            #expect(outcome == .browserAction(BrowserActionResult(
                state: .failed,
                message: expectedMessage
            )))
        }
    }
}

private let placedSafari = RealtimeResolvedApplication(
    entry: AppCatalogEntry(name: "Safari", bundleID: "com.apple.Safari"),
    applicationURL: URL(fileURLWithPath: "/Applications/Safari.app")
)

private actor RecordingPlacedCommandHandler: RealtimeBrowserCommandHandling {
    private let result: BrowserActionResult
    private var captured: [BrowserCommandArguments] = []

    init(result: BrowserActionResult = BrowserActionResult(
        state: .completed,
        message: "Prepared.",
        bundleID: placedSafari.entry.bundleID,
        windowID: 42
    )) {
        self.result = result
    }

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application _: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        captured.append(arguments)
        return result
    }

    func arguments() -> [BrowserCommandArguments] { captured }
}

private enum PlacedCommandFailure: CaseIterable, Sendable {
    case command
    case permission
    case cancellation
}

private actor FailingPlacedCommandHandler: RealtimeBrowserCommandHandling {
    private let failure: PlacedCommandFailure
    private var captured: [BrowserCommandArguments] = []

    init(failure: PlacedCommandFailure) {
        self.failure = failure
    }

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application _: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        captured.append(arguments)
        switch failure {
        case .command:
            throw RealtimeDirectHandlerError.browserInteractionFailed
        case .permission:
            throw ComputerUseError.permissionDenied("test")
        case .cancellation:
            throw CancellationError()
        }
    }

    func arguments() -> [BrowserCommandArguments] { captured }
}

private actor RecordingPreparedDestinationDispatcher:
    RealtimePreparedWindowDestinationDispatching
{
    private var capturedArguments: [BrowserActionArguments] = []
    private var capturedApplications: [RealtimeResolvedApplication] = []

    func dispatchPreparedDestination(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        capturedArguments.append(arguments)
        capturedApplications.append(application)
        return BrowserActionResult(
            state: .completed,
            message: "Placed destination.",
            bundleID: application.entry.bundleID,
            windowID: arguments.windowID
        )
    }

    func arguments() -> [BrowserActionArguments] { capturedArguments }

    func applications() -> [RealtimeResolvedApplication] {
        capturedApplications
    }
}

private actor RecordingPlacedBrowserDestinationHandler:
    RealtimePlacedBrowserDestinationHandling
{
    private var captured: [BrowserActionArguments] = []

    func openPlacedDestination(
        _ arguments: BrowserActionArguments,
        application _: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        captured.append(arguments)
        return BrowserActionResult(
            state: .completed,
            message: "Placed destination.",
            bundleID: placedSafari.entry.bundleID,
            windowID: 42
        )
    }

    func arguments() -> [BrowserActionArguments] { captured }
}

private struct FailingPlacedBrowserDestinationHandler:
    RealtimePlacedBrowserDestinationHandling
{
    let error: any Error & Sendable

    func openPlacedDestination(
        _: BrowserActionArguments,
        application _: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        throw error
    }
}

import Foundation
import JTWingmanComputerUse

protocol RealtimePlacedBrowserDestinationHandling: Sendable {
    func openPlacedDestination(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult
}

struct SystemRealtimePlacedBrowserDestinationHandler:
    RealtimePlacedBrowserDestinationHandling
{
    typealias ApplicationResolver = @Sendable (String) ->
        RealtimeResolvedApplication?

    private let commandHandler: any RealtimeBrowserCommandHandling
    private let destinationDispatcher:
        any RealtimePreparedWindowDestinationDispatching
    private let applicationResolver: ApplicationResolver

    init(
        commandHandler: any RealtimeBrowserCommandHandling =
            SystemRealtimeBrowserCommandHandler(),
        destinationDispatcher:
            any RealtimePreparedWindowDestinationDispatching =
                SystemRealtimeExactWindowBrowserActionDispatcher(),
        applicationResolver: @escaping ApplicationResolver = {
            NSWorkspaceWebService.resolvedApplication(
                bundleIdentifier: $0
            )
        }
    ) {
        self.commandHandler = commandHandler
        self.destinationDispatcher = destinationDispatcher
        self.applicationResolver = applicationResolver
    }

    func openPlacedDestination(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        guard arguments.windowID == nil,
              let placement = arguments.openIn
        else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }

        let validatedArguments = try validated(arguments)
        try Task.checkCancellation()
        let prepared = try await commandHandler.performBrowserCommand(
            BrowserCommandArguments(
                command: placement.command,
                bundleID: arguments.bundleID
            ),
            application: application
        )
        let creation = BrowserNavigationReceipt(
            phase: .creating, navigationObserved: false, windowID: prepared.windowID,
            creationDispatched: true, writeDispatched: false,
            submissionDispatched: false, diagnostic: nil
        )
        do {
            try Task.checkCancellation()
            guard prepared.state == .completed,
                  let bundleID = prepared.bundleID,
                  let windowID = prepared.windowID else {
                throw RealtimeDirectHandlerError.browserInteractionFailed
            }
            let selectedApplication: RealtimeResolvedApplication
            if let application {
                guard application.entry.bundleID.caseInsensitiveCompare(bundleID) == .orderedSame else {
                    throw RealtimeDirectHandlerError.invalidApplicationContext
                }
                selectedApplication = application
            } else {
                guard let resolved = applicationResolver(bundleID) else {
                    throw RealtimeDirectHandlerError.browserInteractionFailed
                }
                selectedApplication = resolved
            }
            let boundArguments = bind(validatedArguments, bundleID: bundleID, windowID: windowID)
            try Task.checkCancellation()
            let result = try await destinationDispatcher.dispatchPreparedDestination(
                boundArguments, application: selectedApplication
            )
            let progress = (result.navigation ?? creation).includingCreation(windowID: windowID)
            return BrowserActionResult(state: result.state, message: result.message,
                bundleID: result.bundleID, windowID: result.windowID, navigation: progress)
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            let failure = error as? BrowserNavigationFailure
            let progress = (failure?.receipt ?? creation).includingCreation(windowID: prepared.windowID)
            throw BrowserNavigationFailure(underlying: failure?.underlying ?? error, receipt: progress)
        }
    }

    private func validated(
        _ arguments: BrowserActionArguments
    ) throws -> BrowserActionArguments {
        switch arguments {
        case .openURL(let value):
            let url = try RealtimeWebURLNormalizer.normalizedURL(
                from: value.url
            )
            return .openURL(OpenURLArguments(
                url: url.absoluteString,
                bundleID: value.bundleID,
                openIn: value.openIn
            ))
        case .openWebSearch(let value):
            let query = value.query.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            guard !query.isEmpty else {
                throw RealtimeDirectHandlerError.emptySearchQuery
            }
            return .openWebSearch(SearchWebArguments(
                query: query,
                bundleID: value.bundleID,
                openIn: value.openIn
            ))
        case .command:
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
    }

    private func bind(
        _ arguments: BrowserActionArguments,
        bundleID: String,
        windowID: UInt32
    ) -> BrowserActionArguments {
        switch arguments {
        case .openURL(let value):
            .openURL(OpenURLArguments(
                url: value.url,
                bundleID: bundleID,
                windowID: windowID,
                openIn: value.openIn
            ))
        case .openWebSearch(let value):
            .openWebSearch(SearchWebArguments(
                query: value.query,
                bundleID: bundleID,
                windowID: windowID,
                openIn: value.openIn
            ))
        case .command:
            preconditionFailure("Placed browser destinations cannot be commands.")
        }
    }
}

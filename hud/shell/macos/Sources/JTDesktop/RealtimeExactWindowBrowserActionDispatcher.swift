import CoreGraphics
import Darwin
import Foundation
import JTWingmanComputerUse

public protocol RealtimeExactWindowBrowserActionDispatching: Sendable {
    func dispatch(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult
}

protocol RealtimePreparedWindowDestinationDispatching: Sendable {
    func dispatchPreparedDestination(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult
}

protocol RealtimeExactWindowInteractionControlling: Sendable {
    func beginInput(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing

}

struct ComputerUseExactWindowInteractionController:
    RealtimeExactWindowInteractionControlling
{
    private let inputService: any TargetedWindowInputServicing

    init(
        inputService: any TargetedWindowInputServicing =
            SystemTargetedWindowInputService(restoresCommandFocus: false)
    ) {
        self.inputService = inputService
    }

    func beginInput(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing {
        try inputService.begin(
            processIdentifier: processIdentifier,
            windowID: windowID
        )
    }

}

public struct SystemRealtimeExactWindowBrowserActionDispatcher:
    RealtimeExactWindowBrowserActionDispatching,
    RealtimePreparedWindowDestinationDispatching
{
    private let workspace: any RealtimeWebWorkspaceServicing
    private let windowInspector: any ComputerUseWindowInspecting
    private let interaction: any RealtimeExactWindowInteractionControlling
    private let postActionSleep: RealtimeDurationSleep
    private let navigationIO: @Sendable (pid_t, CGWindowID?, @escaping (String) throws -> Void) -> any BrowserNavigationIO

    public init() {
        self.init(
            workspace: NSWorkspaceWebService(),
            windowInspector: SystemComputerUseWindowInspector(),
            interaction: ComputerUseExactWindowInteractionController()
        )
    }

    init(
        workspace: any RealtimeWebWorkspaceServicing,
        windowInspector: any ComputerUseWindowInspecting,
        interaction: any RealtimeExactWindowInteractionControlling,
        navigationIO: @escaping @Sendable (pid_t, CGWindowID?, @escaping (String) throws -> Void) -> any BrowserNavigationIO = {
            BrowserNavigationAX(processIdentifier: $0, windowID: $1, pressKey: $2)
        },
        postActionSleep: @escaping RealtimeDurationSleep = { duration in
            try await Task.sleep(for: duration)
        }
    ) {
        self.workspace = workspace
        self.windowInspector = windowInspector
        self.interaction = interaction
        self.postActionSleep = postActionSleep
        self.navigationIO = navigationIO
    }

    public func dispatch(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        guard arguments.openIn == nil || arguments.openIn == .newTab else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        return try await dispatch(
            arguments,
            application: application,
            opensNewTab: true
        )
    }

    func dispatchPreparedDestination(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        switch arguments {
        case .openURL, .openWebSearch:
            return try await dispatch(
                arguments,
                application: application,
                opensNewTab: false
            )
        case .command:
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
    }

    private func dispatch(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication,
        opensNewTab: Bool
    ) async throws -> BrowserActionResult {
        guard let windowID = arguments.windowID,
              let requestedBundleID = arguments.bundleID,
              requestedBundleID.caseInsensitiveCompare(
                  application.entry.bundleID
              ) == .orderedSame
        else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        guard await RealtimeBrowserApplicationCapability.supports(
            application,
            workspace: workspace
        ) else {
            throw RealtimeDirectHandlerError.selectedApplicationCannotHandleURL
        }

        try Task.checkCancellation()
        let target = try liveTarget(
            windowID: windowID,
            application: application
        )
        return try await BrowserActionCoordinator.withProcess(target.ownerProcessIdentifier) {
            try await dispatchWithBrowserLease(arguments, application: application, target: target, opensNewTab: opensNewTab)
        }
    }

    private func dispatchWithBrowserLease(
        _ arguments: BrowserActionArguments, application: RealtimeResolvedApplication,
        target: ComputerUseWindowDescriptor, opensNewTab: Bool
    ) async throws -> BrowserActionResult {
        let session = try interaction.beginInput(
            processIdentifier: target.ownerProcessIdentifier,
            windowID: target.windowID
        )

        var operationError: (any Error)?
        var result: BrowserActionResult?
        do {
            result = try await dispatchUnderInputSession(
                arguments,
                application: application,
                target: target,
                session: session,
                opensNewTab: opensNewTab
            )
        } catch {
            operationError = error
        }

        do {
            try session.finish()
        } catch {
            if let operationError { throw operationError }
            if let receipt = result?.navigation {
                throw BrowserNavigationFailure(underlying: error, receipt: receipt)
            }
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        if let operationError {
            throw operationError
        }
        guard let result else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        try await postActionSleep(
            realtimePostActionObservationGracePeriod
        )
        return result
    }

    private func dispatchUnderInputSession(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication,
        target: ComputerUseWindowDescriptor,
        session: any TargetedWindowInputLeasing,
        opensNewTab: Bool
    ) async throws -> BrowserActionResult {
        let message: String
        var receipt: BrowserNavigationReceipt?
        switch arguments {
        case .openURL(let openArguments):
            let url = try RealtimeWebURLNormalizer.normalizedURL(
                from: openArguments.url
            )
            let navigation = try await submitDestination(
                url.absoluteString + " ",
                target: target,
                session: session,
                opensNewTab: opensNewTab
            )
            receipt = navigation
            guard navigation.submissionCompleted else {
                return BrowserActionResult(state: .failed,
                    message: navigation.phase == .emptyAddressField
                        ? "The address field is empty. Return was not sent. Inspect the existing tab to continue."
                        : "Navigation could not be verified at \(navigation.phase.rawValue). Do not repeat creation or submission; it may already have taken effect.",
                    bundleID: application.entry.bundleID, windowID: target.windowID, navigation: navigation)
            }
            message = destinationMessage(
                verb: "Opened \(url.host ?? "the requested destination")",
                placement: openArguments.openIn,
                applicationName: application.entry.name
            )
        case .openWebSearch(let searchArguments):
            let query = searchArguments.query.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            guard !query.isEmpty else {
                throw RealtimeDirectHandlerError.emptySearchQuery
            }
            let navigation = try await submitDestination(
                query,
                target: target,
                session: session,
                opensNewTab: opensNewTab
            )
            receipt = navigation
            guard navigation.submissionCompleted else {
                return BrowserActionResult(state: .failed,
                    message: navigation.phase == .emptyAddressField
                        ? "The address field is empty. Return was not sent. Inspect the existing tab to continue."
                        : "Navigation could not be verified at \(navigation.phase.rawValue). Do not repeat creation or submission; it may already have taken effect.",
                    bundleID: application.entry.bundleID, windowID: target.windowID, navigation: navigation)
            }
            message = destinationMessage(
                verb: "Submitted the web search",
                placement: searchArguments.openIn,
                applicationName: application.entry.name
            )
        case .command(let commandArguments):
            guard commandArguments.command != .newWindow,
                  commandArguments.command != .newPrivateWindow
            else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            let key = try RealtimeBrowserCommandShortcut.key(
                for: commandArguments.command,
                bundleIdentifier: application.entry.bundleID
            )
            try Task.checkCancellation()
            try session.pressKey(key)
            try Task.checkCancellation()
            message = "Sent the \(commandArguments.command.rawValue.replacingOccurrences(of: "_", with: "-")) command to the selected window in \(application.entry.name)."
        }

        return BrowserActionResult(
            state: .completed,
            message: message,
            bundleID: application.entry.bundleID,
            windowID: target.windowID,
            navigation: receipt
        )
    }

    private func submitDestination(
        _ value: String,
        target: ComputerUseWindowDescriptor,
        session: any TargetedWindowInputLeasing,
        opensNewTab: Bool
    ) async throws -> BrowserNavigationReceipt {
        let io = navigationIO(target.ownerProcessIdentifier, target.windowID) { key in
            try session.pressKey(key)
            // The remaining work only reads the pinned window. Release the
            // input slot before waiting on the network.
            if key == "return" { try session.finish() }
        }
        return try await BrowserNavigationSequence().run(
            value: value, creationKey: opensNewTab ? "command+t" : nil, io: io)
    }

    private func destinationMessage(
        verb: String,
        placement: BrowserOpenPlacement?,
        applicationName: String
    ) -> String {
        let target = switch placement {
        case .newTab:
            "a new tab"
        case .newWindow:
            "a new window"
        case .newPrivateWindow:
            "a new private window"
        case nil:
            "the selected window"
        }
        return "\(verb) in \(target) in \(applicationName)."
    }

    private func liveTarget(
        windowID: CGWindowID,
        application: RealtimeResolvedApplication
    ) throws -> ComputerUseWindowDescriptor {
        guard windowID != 0,
              let target = windowInspector.window(windowID: windowID),
              target.isOnScreen,
              target.ownerBundleIdentifier.caseInsensitiveCompare(
                  application.entry.bundleID
              ) == .orderedSame
        else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        return target
    }
}

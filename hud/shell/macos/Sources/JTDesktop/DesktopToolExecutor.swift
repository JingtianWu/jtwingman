import Foundation
import JTWingmanComputerUse

public enum DesktopToolRequest: Sendable, Equatable {
    case openApp(OpenAppArguments)
    case closeWindow(CloseWindowArguments)
    case browserAction(BrowserActionArguments)
    case openFile(OpenFileArguments)
    case findFiles(FileSearchArguments)
    case mediaControl(MediaControlArguments)
    case reminders(RemindersArguments)
    case notes(NotesArguments)
    case lookAtScreen(LookAtScreenArguments)

    public var name: RootToolName {
        switch self {
        case .openApp: .openApp
        case .closeWindow: .closeWindow
        case .browserAction: .browserAction
        case .openFile: .openFile
        case .findFiles: .findFiles
        case .mediaControl: .mediaControl
        case .reminders: .reminders
        case .notes: .notes
        case .lookAtScreen: .lookAtScreen
        }
    }
}

public enum DesktopToolResult: Sendable, Equatable {
    case openApp(OpenAppResult)
    case closeWindow(CloseWindowResult)
    case browserAction(BrowserActionResult)
    case openFile(OpenFileResult)
    case findFiles(FileSearchResult)
    case mediaControl(MediaControlResult)
    case reminders(RemindersResult)
    case notes(NotesResult)
    case lookAtScreen(ScreenLookResult)

    public var disposition: ToolResultDisposition {
        switch self {
        case .openApp(let value): value.state.disposition
        case .closeWindow(let value): value.state.disposition
        case .browserAction(let value): value.state.disposition
        case .openFile(let value): value.state.disposition
        case .findFiles(let value): value.state.disposition
        case .mediaControl(let value): value.state.disposition
        case .reminders(let value): value.state.disposition
        case .notes(let value): value.state.disposition
        case .lookAtScreen(let value): value.state.disposition
        }
    }

    /// The images that go beside the JSON result: a look's captured window.
    public var images: [DesktopServerImage] {
        switch self {
        case .lookAtScreen(let value):
            value.image.map {
                [DesktopServerImage(
                    mimeType: ScreenLookImage.mimeType,
                    data: $0.pngData.base64EncodedString()
                )]
            } ?? []
        case .openApp, .closeWindow, .browserAction, .openFile, .findFiles, .mediaControl,
             .reminders, .notes:
            []
        }
    }

    public func encodedString() throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let data: Data
        switch self {
        case .openApp(let value): data = try encoder.encode(value)
        case .closeWindow(let value): data = try encoder.encode(value)
        case .browserAction(let value): data = try encoder.encode(value)
        case .openFile(let value): data = try encoder.encode(value)
        case .findFiles(let value): data = try encoder.encode(value)
        case .mediaControl(let value): data = try encoder.encode(value)
        case .reminders(let value): data = try encoder.encode(value)
        case .notes(let value): data = try encoder.encode(value)
        case .lookAtScreen(let value): data = try encoder.encode(value)
        }
        guard let string = String(data: data, encoding: .utf8) else {
            throw JSONValueEncodingError.invalidUTF8
        }
        return string
    }
}

/// The applications a call names, resolved against the catalog JT last showed the model.
public struct DesktopToolExecutionContext: Sendable, Equatable {
    public let resolvedApplications: [RealtimeResolvedApplication]

    public init(resolvedApplications: [RealtimeResolvedApplication]) {
        self.resolvedApplications = resolvedApplications
    }
}

public protocol DesktopToolExecuting: Sendable {
    func execute(
        request: DesktopToolRequest,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult
}

/// One application action at a time.
actor DesktopApplicationWorkGate {
    private var busy = false
    private var waiters: [(UUID, CheckedContinuation<Void, Error>)] = []

    func run<Value: Sendable>(
        _ operation: @Sendable () async throws -> Value
    ) async throws -> Value {
        try Task.checkCancellation()
        if busy {
            let id = UUID()
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                    if Task.isCancelled {
                        continuation.resume(throwing: CancellationError())
                    } else {
                        waiters.append((id, continuation))
                    }
                }
            } onCancel: {
                Task { await self.cancelWaiter(id) }
            }
        } else {
            busy = true
        }
        defer {
            if waiters.isEmpty {
                busy = false
            } else {
                waiters.removeFirst().1.resume()
            }
        }
        try Task.checkCancellation()
        return try await operation()
    }

    private func cancelWaiter(_ id: UUID) {
        guard let index = waiters.firstIndex(where: { $0.0 == id }) else { return }
        waiters.remove(at: index).1.resume(throwing: CancellationError())
    }
}

/// Runs the desktop tools.
public struct DesktopToolExecutor: DesktopToolExecuting {
    private let openAppHandler: any RealtimeOpenAppHandling
    private let closeWindowHandler: any RealtimeCloseWindowHandling
    private let openURLHandler: any RealtimeOpenURLHandling
    private let searchWebHandler: any RealtimeSearchWebHandling
    private let browserCommandHandler: any RealtimeBrowserCommandHandling
    private let exactWindowBrowserActionDispatcher:
        any RealtimeExactWindowBrowserActionDispatching
    private let placedBrowserDestinationHandler:
        any RealtimePlacedBrowserDestinationHandling
    private let openFileHandler: any RealtimeOpenFileHandling
    private let fileSearchHandler: any RealtimeFileSearchHandling
    private let mediaController: any MediaControlling
    private let remindersHandler: any RemindersHandling
    private let notesHandler: any NotesHandling
    private let screenLookHandler: any ScreenLookHandling
    private let workGate = DesktopApplicationWorkGate()

    public init(
        openAppHandler: any RealtimeOpenAppHandling =
            SystemRealtimeOpenAppHandler(),
        closeWindowHandler: any RealtimeCloseWindowHandling =
            SystemRealtimeCloseWindowHandler(),
        openURLHandler: any RealtimeOpenURLHandling =
            SystemRealtimeOpenURLHandler(),
        searchWebHandler: any RealtimeSearchWebHandling =
            SystemRealtimeSearchWebHandler(),
        browserCommandHandler: any RealtimeBrowserCommandHandling =
            SystemRealtimeBrowserCommandHandler(),
        exactWindowBrowserActionDispatcher:
            any RealtimeExactWindowBrowserActionDispatching =
                SystemRealtimeExactWindowBrowserActionDispatcher(),
        openFileHandler: any RealtimeOpenFileHandling =
            SystemRealtimeOpenFileHandler(),
        fileSearchHandler: any RealtimeFileSearchHandling =
            SpotlightFileSearchHandler(),
        mediaController: any MediaControlling = MediaController(),
        remindersHandler: any RemindersHandling = RemindersHandler(),
        notesHandler: any NotesHandling = NotesHandler(),
        screenLookHandler: any ScreenLookHandling =
            SystemScreenLookHandler()
    ) {
        let placedHandler: any RealtimePlacedBrowserDestinationHandling
        if let destinationDispatcher = exactWindowBrowserActionDispatcher
            as? any RealtimePreparedWindowDestinationDispatching
        {
            placedHandler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: browserCommandHandler,
                destinationDispatcher: destinationDispatcher
            )
        } else {
            placedHandler = SystemRealtimePlacedBrowserDestinationHandler(
                commandHandler: browserCommandHandler
            )
        }
        self.init(
            openAppHandler: openAppHandler,
            closeWindowHandler: closeWindowHandler,
            openURLHandler: openURLHandler,
            searchWebHandler: searchWebHandler,
            browserCommandHandler: browserCommandHandler,
            exactWindowBrowserActionDispatcher:
                exactWindowBrowserActionDispatcher,
            placedBrowserDestinationHandler: placedHandler,
            openFileHandler: openFileHandler,
            fileSearchHandler: fileSearchHandler,
            mediaController: mediaController,
            remindersHandler: remindersHandler,
            notesHandler: notesHandler,
            screenLookHandler: screenLookHandler
        )
    }

    init(
        openAppHandler: any RealtimeOpenAppHandling,
        closeWindowHandler: any RealtimeCloseWindowHandling,
        openURLHandler: any RealtimeOpenURLHandling,
        searchWebHandler: any RealtimeSearchWebHandling,
        browserCommandHandler: any RealtimeBrowserCommandHandling,
        exactWindowBrowserActionDispatcher:
            any RealtimeExactWindowBrowserActionDispatching,
        placedBrowserDestinationHandler:
            any RealtimePlacedBrowserDestinationHandling,
        openFileHandler: any RealtimeOpenFileHandling,
        fileSearchHandler: any RealtimeFileSearchHandling = SpotlightFileSearchHandler(),
        mediaController: any MediaControlling = MediaController(),
        remindersHandler: any RemindersHandling = RemindersHandler(),
        notesHandler: any NotesHandling = NotesHandler(),
        screenLookHandler: any ScreenLookHandling = SystemScreenLookHandler()
    ) {
        self.openAppHandler = openAppHandler
        self.closeWindowHandler = closeWindowHandler
        self.openURLHandler = openURLHandler
        self.searchWebHandler = searchWebHandler
        self.browserCommandHandler = browserCommandHandler
        self.exactWindowBrowserActionDispatcher =
            exactWindowBrowserActionDispatcher
        self.placedBrowserDestinationHandler =
            placedBrowserDestinationHandler
        self.openFileHandler = openFileHandler
        self.fileSearchHandler = fileSearchHandler
        self.mediaController = mediaController
        self.remindersHandler = remindersHandler
        self.notesHandler = notesHandler
        self.screenLookHandler = screenLookHandler
    }

    init(
        placedBrowserDestinationHandler:
            any RealtimePlacedBrowserDestinationHandling
    ) {
        self.init(
            openAppHandler: SystemRealtimeOpenAppHandler(),
            closeWindowHandler: SystemRealtimeCloseWindowHandler(),
            openURLHandler: SystemRealtimeOpenURLHandler(),
            searchWebHandler: SystemRealtimeSearchWebHandler(),
            browserCommandHandler: SystemRealtimeBrowserCommandHandler(),
            exactWindowBrowserActionDispatcher:
                SystemRealtimeExactWindowBrowserActionDispatcher(),
            placedBrowserDestinationHandler:
                placedBrowserDestinationHandler,
            openFileHandler: SystemRealtimeOpenFileHandler()
        )
    }

    public func execute(
        request: DesktopToolRequest,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        switch request {
        case .openApp(let arguments):
            return try await executeOpenApp(arguments, context: context)
        case .closeWindow(let arguments):
            return try await executeCloseWindow(arguments, context: context)
        case .browserAction(let arguments):
            return try await executeBrowserAction(arguments, context: context)
        case .openFile(let arguments):
            return try await executeOpenFile(arguments)
        case .findFiles(let arguments):
            return try await executeFindFiles(arguments)
        case .mediaControl(let arguments):
            // Media control changes no window or focus, so it does not wait for application work.
            let result = await mediaController.control(arguments)
            try Task.checkCancellation()
            return .mediaControl(result)
        case .reminders(let arguments):
            // Reminders changes no window or focus, so it does not wait for application work.
            let result = await remindersHandler.handle(arguments)
            try Task.checkCancellation()
            return .reminders(result)
        case .notes(let arguments):
            // Notes changes no window or focus, so it does not wait for application work.
            let result = await notesHandler.handle(arguments)
            try Task.checkCancellation()
            return .notes(result)
        case .lookAtScreen(let arguments):
            return try await executeLookAtScreen(arguments)
        }
    }

    private func performApplicationWork<Value: Sendable>(
        _ operation: @Sendable () async throws -> Value
    ) async throws -> Value {
        try await workGate.run(operation)
    }

    private func executeOpenApp(
        _ arguments: OpenAppArguments,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        let name = context.resolvedApplications.first {
            $0.entry.bundleID.caseInsensitiveCompare(arguments.bundleID)
                == .orderedSame
        }?.entry.name ?? "The app"
        do {
            let application = try Self.resolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            let result = try await performApplicationWork {
                try await openAppHandler.openApp(
                    arguments,
                    application: application
                )
            }
            return .openApp(result)
        } catch let error as AppForegroundError {
            let message: String
            switch error {
            case .launchTimedOut:
                message = "\(name) did not finish launching before the timeout."
            case .activationRejected:
                message = "\(name) is running, but the request to bring it to the foreground was rejected."
            case .activationTimedOut(let wasAlreadyRunning):
                message = wasAlreadyRunning
                    ? "\(name) is running but could not be brought to the foreground."
                    : "\(name) launched but could not be brought to the foreground."
            case .terminatedBeforeActivation:
                message = "\(name) quit before it could be brought to the foreground."
            }
            return .openApp(OpenAppResult(state: .failed, message: message))
        } catch ComputerUseError.permissionDenied {
            return .openApp(OpenAppResult(
                state: .failed,
                message: "\(name) is unavailable for safety reasons."
            ))
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .openApp(OpenAppResult(
                state: .failed,
                message: "The app could not be verified as open."
            ))
        }
    }

    private func executeCloseWindow(
        _ arguments: CloseWindowArguments,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        let name = context.resolvedApplications.first {
            $0.entry.bundleID.caseInsensitiveCompare(arguments.bundleID)
                == .orderedSame
        }?.entry.name ?? "The app"
        do {
            let application = try Self.resolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            let result = try await performApplicationWork {
                try await closeWindowHandler.closeWindow(
                    arguments,
                    application: application
                )
            }
            try Task.checkCancellation()
            return .closeWindow(result)
        } catch ComputerUseError.permissionDenied(let diagnostic) {
            try Task.checkCancellation()
            let message = diagnostic.hasPrefix(
                "Accessibility permission is required."
            )
                ? "Accessibility permission is required to close windows."
                : "\(name) is unavailable for safety reasons."
            return .closeWindow(CloseWindowResult(state: .failed, message: message))
        } catch let error as AppWindowCloseError {
            let message: String
            switch error {
            case .noPreferredWindow:
                message = "No active window could be identified in \(name)."
            case .windowNotClosable:
                message = "The active window in \(name) cannot be closed."
            case .closeTimedOut:
                message = "The window in \(name) is still open and may require user attention."
            case .closeRejected:
                message = "The window could not be verified as closed."
            }
            return .closeWindow(CloseWindowResult(state: .failed, message: message))
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .closeWindow(CloseWindowResult(
                state: .failed,
                message: "The window could not be verified as closed."
            ))
        }
    }

    private func executeOpenURL(
        _ arguments: OpenURLArguments,
        context: DesktopToolExecutionContext
    ) async throws -> OpenURLResult {
        do {
            guard arguments.windowID == nil else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            let application = try Self.optionalResolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            return try await performApplicationWork {
                try await openURLHandler.openURL(
                    arguments,
                    application: application,
                    applicationRequirement: .browser
                )
            }
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return OpenURLResult(
                state: .failed,
                message: Self.openURLFailureMessage(error)
            )
        }
    }

    private func executeBrowserAction(
        _ arguments: BrowserActionArguments,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        if arguments.windowID != nil {
            do {
                guard let bundleID = arguments.bundleID else {
                    throw RealtimeDirectHandlerError
                        .invalidApplicationContext
                }
                let application = try Self.resolvedApplication(
                    bundleIdentifier: bundleID,
                    in: context
                )
                let result = try await performApplicationWork {
                    try await exactWindowBrowserActionDispatcher.dispatch(
                        arguments,
                        application: application
                    )
                }
                return .browserAction(result)
            } catch ComputerUseError.permissionDenied {
                try Task.checkCancellation()
                return .browserAction(BrowserActionResult(
                    state: .failed,
                    message: "Accessibility permission is required to operate an exact browser window.",
                    bundleID: arguments.bundleID,
                    windowID: arguments.windowID
                ))
            } catch let failure as BrowserNavigationFailure {
                return try Self.navigationFailureResult(failure, bundleID: arguments.bundleID)
            } catch {
                try Self.rethrowCancellationIfNeeded(error)
                return .browserAction(BrowserActionResult(
                    state: .failed,
                    message: "The selected browser window could not be verified or operated.",
                    bundleID: arguments.bundleID,
                    windowID: arguments.windowID
                ))
            }
        }

        if arguments.openIn != nil {
            return try await executePlacedBrowserDestination(
                arguments,
                context: context
            )
        }

        switch arguments {
        case .openURL(let openURLArguments):
            let openURLResult = try await executeOpenURL(
                openURLArguments,
                context: context
            )
            return .browserAction(BrowserActionResult(
                state: openURLResult.state == .completed
                    ? .completed
                    : .failed,
                message: openURLResult.message
            ))
        case .openWebSearch(let searchArguments):
            let searchResult = try await executeSearchWeb(
                searchArguments,
                context: context
            )
            return .browserAction(BrowserActionResult(
                state: searchResult.state == .completed
                    ? .completed
                    : .failed,
                message: searchResult.message
            ))
        case .command(let commandArguments):
            return try await executeBrowserCommand(
                commandArguments,
                context: context
            )
        }
    }

    private static func navigationFailureResult(
        _ failure: BrowserNavigationFailure, bundleID: String?
    ) throws -> DesktopToolResult {
        try rethrowCancellationIfNeeded(failure.underlying)
        return .browserAction(BrowserActionResult(
            state: .failed,
            message: failure.receipt.navigationObserved
                ? "Navigation was observed, but subsequent browser processing failed."
                : "Browser navigation could not be verified. Inspect the existing browser surface before retrying.",
            bundleID: bundleID, windowID: failure.receipt.windowID,
            navigation: failure.receipt
        ))
    }

    private func executePlacedBrowserDestination(
        _ arguments: BrowserActionArguments,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        do {
            let application = try Self.optionalResolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            let result = try await performApplicationWork {
                try await placedBrowserDestinationHandler
                    .openPlacedDestination(
                        arguments,
                        application: application
                    )
            }
            return .browserAction(result)
        } catch ComputerUseError.permissionDenied(let diagnostic) {
            try Task.checkCancellation()
            let message = diagnostic.hasPrefix(
                "Accessibility permission is required."
            )
                ? "Accessibility permission is required to open the destination in the requested browser surface."
                : "The selected browser is unavailable for safety reasons."
            return .browserAction(BrowserActionResult(state: .failed, message: message))
        } catch let failure as BrowserNavigationFailure {
            return try Self.navigationFailureResult(failure, bundleID: arguments.bundleID)
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .browserAction(BrowserActionResult(
                state: .failed,
                message: Self.placedDestinationFailureMessage(error)
            ))
        }
    }

    private func executeBrowserCommand(
        _ arguments: BrowserCommandArguments,
        context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        do {
            let application = try Self.optionalResolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            let result = try await performApplicationWork {
                try await browserCommandHandler.performBrowserCommand(
                    arguments,
                    application: application
                )
            }
            return .browserAction(result)
        } catch ComputerUseError.permissionDenied(let diagnostic) {
            try Task.checkCancellation()
            let message = diagnostic.hasPrefix(
                "Accessibility permission is required."
            )
                ? "Accessibility permission is required to send browser commands."
                : "The selected browser is unavailable for safety reasons."
            return .browserAction(BrowserActionResult(state: .failed, message: message))
        } catch let failure as BrowserNavigationFailure {
            return try Self.navigationFailureResult(failure, bundleID: arguments.bundleID)
        } catch ComputerUseError.appNotFound {
            try Task.checkCancellation()
            return .browserAction(BrowserActionResult(
                state: .failed,
                message: "The selected browser is no longer running."
            ))
        } catch let error as AppForegroundError {
            try Self.rethrowCancellationIfNeeded(error)
            let name = Self.browserName(for: arguments, in: context)
            let message: String
            switch error {
            case .launchTimedOut:
                message = "\(name) did not finish launching before the timeout."
            case .activationRejected:
                message = "\(name) is running, but the request to bring it to the foreground was rejected."
            case .activationTimedOut(let wasAlreadyRunning):
                message = wasAlreadyRunning
                    ? "\(name) is running but could not be brought to the foreground."
                    : "\(name) launched but could not be brought to the foreground."
            case .terminatedBeforeActivation:
                message = "\(name) quit before the browser command could be sent."
            }
            return .browserAction(BrowserActionResult(state: .failed, message: message))
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .browserAction(BrowserActionResult(
                state: .failed,
                message: Self.browserCommandFailureMessage(error)
            ))
        }
    }

    private func executeSearchWeb(
        _ arguments: SearchWebArguments,
        context: DesktopToolExecutionContext
    ) async throws -> SearchWebResult {
        do {
            guard arguments.windowID == nil else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            let application = try Self.optionalResolvedApplication(
                bundleIdentifier: arguments.bundleID,
                in: context
            )
            return try await performApplicationWork {
                try await searchWebHandler.searchWeb(
                    arguments,
                    application: application
                )
            }
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return SearchWebResult(
                state: .failed,
                message: Self.searchWebFailureMessage(error)
            )
        }
    }

    private func executeOpenFile(
        _ arguments: OpenFileArguments
    ) async throws -> DesktopToolResult {
        do {
            let result = try await performApplicationWork {
                try await openFileHandler.openFile(arguments)
            }
            return .openFile(result)
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .openFile(OpenFileResult(
                state: .failed,
                message: Self.openFileFailureMessage(error)
            ))
        }
    }

    /// A search acts on no app, so it does not wait for application work.
    private func executeFindFiles(
        _ arguments: FileSearchArguments
    ) async throws -> DesktopToolResult {
        do {
            return .findFiles(try await fileSearchHandler.findFiles(arguments))
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .findFiles(FileSearchResult(
                state: .failed,
                message: Self.findFilesFailureMessage(error),
                files: [],
                moreMatched: 0
            ))
        }
    }

    /// A look acts on no app, so it does not wait for application work.
    private func executeLookAtScreen(
        _ arguments: LookAtScreenArguments
    ) async throws -> DesktopToolResult {
        do {
            return .lookAtScreen(try await screenLookHandler.look(arguments))
        } catch {
            try Self.rethrowCancellationIfNeeded(error)
            return .lookAtScreen(ScreenLookResult(
                state: .failed,
                message: "The window could not be captured."
            ))
        }
    }

    private static func resolvedApplication(
        bundleIdentifier: String,
        in context: DesktopToolExecutionContext
    ) throws -> RealtimeResolvedApplication {
        let matches = context.resolvedApplications.filter {
            $0.entry.bundleID.caseInsensitiveCompare(bundleIdentifier)
                == .orderedSame
        }
        guard matches.count == 1, let application = matches.first else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        return application
    }

    private static func optionalResolvedApplication(
        bundleIdentifier: String?,
        in context: DesktopToolExecutionContext
    ) throws -> RealtimeResolvedApplication? {
        guard let bundleIdentifier else { return nil }
        return try resolvedApplication(
            bundleIdentifier: bundleIdentifier,
            in: context
        )
    }

    private static func rethrowCancellationIfNeeded(
        _ error: any Error
    ) throws {
        if error is CancellationError || Task.isCancelled {
            throw CancellationError()
        }
    }

    private static func openURLFailureMessage(_ error: any Error) -> String {
        switch error as? RealtimeDirectHandlerError {
        case .invalidURL:
            "The destination is not a valid http or https URL."
        case .noDefaultWebHandler:
            "No default web browser is available."
        case .selectedApplicationCannotHandleURL:
            "The selected app is not a verified web browser."
        default:
            "macOS did not verify that the destination was opened."
        }
    }

    private static func searchWebFailureMessage(_ error: any Error) -> String {
        switch error as? RealtimeDirectHandlerError {
        case .emptySearchQuery:
            "The search query is empty."
        case .noDefaultWebHandler:
            "No default web browser is available."
        case .selectedApplicationCannotHandleURL:
            "The selected app is not a verified web browser."
        default:
            "The browser did not verify that the search was submitted."
        }
    }

    private static func placedDestinationFailureMessage(
        _ error: any Error
    ) -> String {
        switch error as? RealtimeDirectHandlerError {
        case .invalidURL:
            "The destination is not a valid http or https URL."
        case .emptySearchQuery:
            "The search query is empty."
        case .noDefaultWebHandler, .noActiveWebBrowser:
            "No web browser is available for the requested destination."
        case .selectedApplicationCannotHandleURL:
            "The selected app is not a verified web browser."
        case .unsupportedPrivateWindowShortcut:
            "The selected browser does not have a verified private-window shortcut."
        default:
            "The requested browser surface or destination could not be verified."
        }
    }

    private static func browserName(
        for arguments: BrowserCommandArguments,
        in context: DesktopToolExecutionContext
    ) -> String {
        guard let bundleID = arguments.bundleID else { return "The browser" }
        return context.resolvedApplications.first {
            $0.entry.bundleID.caseInsensitiveCompare(bundleID) == .orderedSame
        }?.entry.name ?? "The browser"
    }

    private static func browserCommandFailureMessage(
        _ error: any Error
    ) -> String {
        switch error as? RealtimeDirectHandlerError {
        case .noActiveWebBrowser:
            "No active web browser is available for that action."
        case .browserNotRunning(let name):
            "\(name) is not running, so it has no current tab for that action."
        case .unsupportedPrivateWindowShortcut:
            "The selected browser does not have a verified private-window shortcut."
        case .browserLaunchFailed(let name):
            "\(name) could not be launched."
        case .browserCommandDispatchFailed(let name):
            "The browser command could not be sent to \(name)."
        case .noDefaultWebHandler:
            "No default web browser is available."
        case .selectedApplicationCannotHandleURL:
            "The selected app is not a verified web browser."
        default:
            "The browser command could not be sent."
        }
    }

    private static func findFilesFailureMessage(_ error: any Error) -> String {
        switch error as? FileSearchError {
        case .folderNotFound:
            "No folder exists at that path; give an absolute folder or one starting with ~/."
        case .invalidDate:
            "Dates must be days written YYYY-MM-DD, and the range must not end before it starts."
        case .invalidLimit:
            "limit must be between 1 and \(FileSearchPlan.maxLimit)."
        default:
            "Spotlight could not run the search."
        }
    }

    private static func openFileFailureMessage(_ error: any Error) -> String {
        switch error as? OpenFileError {
        case .invalidPath:
            "The path must be absolute or start with ~/."
        case .notFound:
            "No file or folder exists at that path."
        case .application:
            "That is an app; open it with open_app."
        case .executable:
            "That file would run as a program, so it was not opened."
        case .noDefaultApplication:
            "No app is set to open that kind of file."
        default:
            "macOS did not verify that the file was opened."
        }
    }
}

public extension FileSearchResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

import AppKit
import Foundation
import JTWingmanComputerUse
import Network

public enum RealtimeDirectHandlerError: Error, Sendable, Equatable {
    case invalidApplicationContext
    case invalidURL
    case noDefaultWebHandler
    case selectedApplicationCannotHandleURL
    case emptySearchQuery
    case openRejected
    case browserInteractionFailed
    case noActiveWebBrowser
    case browserNotRunning(String)
    case unsupportedPrivateWindowShortcut(String)
    case browserLaunchFailed(String)
    case browserCommandDispatchFailed(String)
}

public protocol RealtimeOpenAppHandling: Sendable {
    func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult
}

public protocol RealtimeCloseWindowHandling: Sendable {
    func closeWindow(
        _ arguments: CloseWindowArguments,
        application: RealtimeResolvedApplication
    ) async throws -> CloseWindowResult
}

public protocol RealtimeOpenURLHandling: Sendable {
    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> OpenURLResult

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult
}

public extension RealtimeOpenURLHandling {
    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult {
        guard applicationRequirement == .registeredHandler else {
            throw RealtimeDirectHandlerError
                .selectedApplicationCannotHandleURL
        }
        return try await openURL(arguments, application: application)
    }
}

public enum RealtimeOpenURLApplicationRequirement: Sendable, Equatable {
    case registeredHandler
    case browser
}

public protocol RealtimeSearchWebHandling: Sendable {
    func searchWeb(
        _ arguments: SearchWebArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> SearchWebResult
}

public protocol RealtimeWebWorkspaceServicing: Sendable {
    func defaultApplication(
        for url: URL
    ) async -> RealtimeResolvedApplication?

    func application(
        _ application: RealtimeResolvedApplication,
        canOpen url: URL
    ) async -> Bool

    func open(
        _ url: URL,
        with application: RealtimeResolvedApplication?
    ) async throws
}

public protocol RealtimeBrowserInteractionControlling: Sendable {
    func pressKey(
        bundleIdentifier: String,
        key: String
    ) async throws

    func replaceFocusedText(
        bundleIdentifier: String,
        text: String
    ) async throws -> Bool

    func submitSearch(
        bundleIdentifier: String,
        query: String
    ) async throws -> Bool
}

public enum RealtimeWebURLNormalizer {
    private static let uppercaseHexDigits = Array(
        "0123456789ABCDEF".utf8
    )

    public static func normalizedURL(from value: String) throws -> URL {
        let trimmed = value.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
        guard !trimmed.isEmpty,
              let strictInput = strictURLString(from: trimmed),
              !trimmed.unicodeScalars.contains(where: {
                  CharacterSet.whitespacesAndNewlines.contains($0)
                      || CharacterSet.controlCharacters.contains($0)
              })
        else {
            throw RealtimeDirectHandlerError.invalidURL
        }

        let isSchemelessAuthorityWithPort =
            looksLikeSchemelessAuthorityWithPort(trimmed)
        let initialComponents = URLComponents(
            string: strictInput,
            encodingInvalidCharacters: false
        )
        guard initialComponents != nil || isSchemelessAuthorityWithPort else {
            throw RealtimeDirectHandlerError.invalidURL
        }
        let needsWebScheme = isSchemelessAuthorityWithPort
            || initialComponents?.scheme == nil
        let candidate = needsWebScheme
            ? "https://\(trimmed)"
            : trimmed
        let strictCandidate = needsWebScheme
            ? "https://\(strictInput)"
            : strictInput
        guard let components = URLComponents(
                  string: strictCandidate,
                  encodingInvalidCharacters: false
              ),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              hasValidWebHost(components),
              hasValidWebPort(components),
              components.user == nil,
              components.password == nil,
              let outputComponents = URLComponents(string: candidate),
              outputComponents.host?.isEmpty == false,
              let url = outputComponents.url
        else {
            throw RealtimeDirectHandlerError.invalidURL
        }
        return url
    }

    private static func looksLikeSchemelessAuthorityWithPort(
        _ value: String
    ) -> Bool {
        let authority = value.prefix { character in
            character != "/" && character != "?" && character != "#"
        }
        if authority.first == "[",
           let closingBracket = authority.firstIndex(of: "]")
        {
            let suffix = authority[authority.index(after: closingBracket)...]
            return suffix.first == ":" && isDecimalPort(suffix.dropFirst())
        }
        guard let colon = authority.lastIndex(of: ":") else { return false }
        let host = authority[..<colon]
        let port = authority[authority.index(after: colon)...]
        guard isDecimalPort(port) else { return false }
        return host.lowercased() == "localhost" || host.contains(".")
    }

    private static func isDecimalPort(_ value: Substring) -> Bool {
        !value.isEmpty && value.utf8.allSatisfy(isASCIIDigit)
    }

    private static func strictURLString(from value: String) -> String? {
        guard hasValidPercentEncoding(value) else { return nil }
        var encoded: [UInt8] = []
        encoded.reserveCapacity(value.utf8.count)
        for byte in value.utf8 {
            if byte < 0x80 {
                encoded.append(byte)
            } else {
                encoded.append(0x25)
                encoded.append(uppercaseHexDigits[Int(byte >> 4)])
                encoded.append(uppercaseHexDigits[Int(byte & 0x0F)])
            }
        }
        return String(decoding: encoded, as: UTF8.self)
    }

    private static func hasValidPercentEncoding(_ value: String) -> Bool {
        var expectedHexDigits = 0
        for scalar in value.unicodeScalars {
            if expectedHexDigits > 0 {
                guard isASCIIHexDigit(scalar.value) else { return false }
                expectedHexDigits -= 1
            } else if scalar.value == 0x25 {
                expectedHexDigits = 2
            }
        }
        return expectedHexDigits == 0
    }

    private static func hasValidWebHost(_ components: URLComponents) -> Bool {
        guard let encodedHost = components.percentEncodedHost,
              let decodedHost = components.host,
              !decodedHost.isEmpty
        else {
            return false
        }

        if encodedHost.first == "[" {
            guard encodedHost.last == "]",
                  decodedHost.first == "[",
                  decodedHost.last == "]"
            else {
                return false
            }
            let address = String(decodedHost.dropFirst().dropLast())
            return isValidIPv6Address(address)
        }

        guard !decodedHost.unicodeScalars.contains(where: {
            isForbiddenDomainScalar($0.value)
        }) else {
            return false
        }

        var canonicalComponents = URLComponents()
        canonicalComponents.scheme = "https"
        canonicalComponents.host = decodedHost
        canonicalComponents.path = "/"
        guard let asciiHost = canonicalComponents.url?.host(),
              !asciiHost.isEmpty,
              !asciiHost.unicodeScalars.contains(where: {
                  isForbiddenDomainScalar($0.value)
              })
        else {
            return false
        }
        return !endsInANumber(asciiHost) || isValidIPv4Address(asciiHost)
    }

    private static func hasValidWebPort(_ components: URLComponents) -> Bool {
        guard let range = components.rangeOfPort,
              let source = components.string
        else {
            return true
        }
        guard !source[range].isEmpty else { return true }
        guard let port = components.port else { return false }
        return (0...65_535).contains(port)
    }

    private static func isValidIPv6Address(_ address: String) -> Bool {
        guard !address.contains("%"), IPv6Address(address) != nil else {
            return false
        }
        guard let separator = address.lastIndex(of: ":") else {
            return true
        }
        let ipv4Suffix = address[address.index(after: separator)...]
        guard ipv4Suffix.contains(".") else { return true }
        let parts = ipv4Suffix.split(
            separator: ".",
            omittingEmptySubsequences: false
        )
        return parts.count == 4 && parts.allSatisfy { part in
            guard !part.isEmpty,
                  part.utf8.allSatisfy(isASCIIDigit),
                  part.count == 1 || part.first != "0",
                  let value = UInt16(part)
            else {
                return false
            }
            return value <= 255
        }
    }

    private static func endsInANumber(_ host: String) -> Bool {
        var parts = host.split(
            separator: ".",
            omittingEmptySubsequences: false
        )
        if parts.last?.isEmpty == true {
            parts.removeLast()
        }
        guard let last = parts.last, !last.isEmpty else { return false }
        if last.utf8.allSatisfy(isASCIIDigit) {
            return true
        }
        guard last.count >= 2,
              last.first == "0",
              let second = last.dropFirst().first,
              second == "x" || second == "X"
        else {
            return false
        }
        return last.dropFirst(2).utf8.allSatisfy {
            isASCIIHexDigit(UInt32($0))
        }
    }

    private static func isValidIPv4Address(_ host: String) -> Bool {
        var parts = host.split(
            separator: ".",
            omittingEmptySubsequences: false
        )
        if parts.last?.isEmpty == true {
            parts.removeLast()
        }
        guard (1...4).contains(parts.count) else { return false }

        let numbers = parts.compactMap(parseIPv4Number)
        guard numbers.count == parts.count,
              numbers.dropLast().allSatisfy({ $0 <= 255 }),
              let last = numbers.last
        else {
            return false
        }
        let maximumLastValue = UInt64(1) << (8 * (5 - numbers.count))
        return last < maximumLastValue
    }

    private static func parseIPv4Number(_ part: Substring) -> UInt64? {
        guard !part.isEmpty else { return nil }
        var digits = part
        var radix = 10
        let second = part.count >= 2
            ? part[part.index(after: part.startIndex)]
            : nil
        if part.count >= 2,
           part.first == "0",
           second == "x" || second == "X"
        {
            digits = part.dropFirst(2)
            radix = 16
        } else if part.count >= 2, part.first == "0" {
            digits = part.dropFirst()
            radix = 8
        }
        guard !digits.isEmpty else { return 0 }
        return UInt64(digits, radix: radix)
    }

    private static func isASCIIHexDigit(_ value: UInt32) -> Bool {
        (0x30...0x39).contains(value)
            || (0x41...0x46).contains(value)
            || (0x61...0x66).contains(value)
    }

    private static func isASCIIDigit(_ value: UInt8) -> Bool {
        (0x30...0x39).contains(value)
    }

    private static func isForbiddenDomainScalar(_ value: UInt32) -> Bool {
        if value <= 0x20 || value == 0x7F { return true }
        switch value {
        case 0x23, 0x25, 0x2F, 0x3A, 0x3C, 0x3E, 0x3F,
             0x40, 0x5B, 0x5C, 0x5D, 0x5E, 0x7C:
            return true
        default:
            return false
        }
    }
}

public struct SystemRealtimeOpenAppHandler: RealtimeOpenAppHandling {
    private let foregroundService: any AppForegroundServicing

    public init(
        foregroundService: any AppForegroundServicing =
            SystemAppForegroundService()
    ) {
        self.foregroundService = foregroundService
    }

    public func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult {
        guard application.matches(bundleIdentifier: arguments.bundleID) else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        try Task.checkCancellation()
        _ = try await foregroundService.openOrActivate(
            bundleIdentifier: application.entry.bundleID
        )
        return OpenAppResult(
            state: .completed,
            message: "Opened \(application.entry.name)."
        )
    }
}

public struct SystemRealtimeCloseWindowHandler: RealtimeCloseWindowHandling {
    private let closeService: any AppWindowCloseServicing

    public init(
        closeService: any AppWindowCloseServicing =
            SystemAppWindowCloseService()
    ) {
        self.closeService = closeService
    }

    public func closeWindow(
        _ arguments: CloseWindowArguments,
        application: RealtimeResolvedApplication
    ) async throws -> CloseWindowResult {
        guard application.matches(bundleIdentifier: arguments.bundleID) else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        try Task.checkCancellation()
        let disposition = try await closeService.closeWindow(
            bundleIdentifier: application.entry.bundleID
        )
        try Task.checkCancellation()
        switch disposition {
        case .closed:
            return CloseWindowResult(
                state: .completed,
                message: "Closed a window in \(application.entry.name)."
            )
        case .noOpenWindow:
            return CloseWindowResult(
                state: .completed,
                message: "\(application.entry.name) has no open window to close."
            )
        }
    }
}

public struct SystemRealtimeOpenURLHandler: RealtimeOpenURLHandling {
    private let workspace: any RealtimeWebWorkspaceServicing

    public init(
        workspace: any RealtimeWebWorkspaceServicing =
            NSWorkspaceWebService()
    ) {
        self.workspace = workspace
    }

    public func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> OpenURLResult {
        try await openURL(
            arguments,
            application: application,
            applicationRequirement: .registeredHandler
        )
    }

    public func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult {
        guard arguments.windowID == nil else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        let url = try RealtimeWebURLNormalizer.normalizedURL(
            from: arguments.url
        )
        let selectedApplication: RealtimeResolvedApplication?
        if let bundleID = arguments.bundleID {
            guard let application,
                  application.matches(bundleIdentifier: bundleID)
            else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            if applicationRequirement == .browser,
               !RealtimeBrowserApplicationCapability.recognizes(application)
            {
                throw RealtimeDirectHandlerError
                    .selectedApplicationCannotHandleURL
            }
            guard await workspace.application(
                application,
                canOpen: url
            ) else {
                throw RealtimeDirectHandlerError
                    .selectedApplicationCannotHandleURL
            }
            selectedApplication = application
        } else {
            guard application == nil else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            guard let defaultApplication = await workspace.defaultApplication(
                for: url
            ) else {
                throw RealtimeDirectHandlerError.noDefaultWebHandler
            }
            if applicationRequirement == .browser,
               !RealtimeBrowserApplicationCapability.recognizes(
                   defaultApplication
               )
            {
                throw RealtimeDirectHandlerError.noDefaultWebHandler
            }
            selectedApplication = nil
        }

        try Task.checkCancellation()
        try await workspace.open(url, with: selectedApplication)
        let destination = url.host ?? "the requested destination"
        let handler = selectedApplication?.entry.name
            ?? "the default browser"
        return OpenURLResult(
            state: .completed,
            message: "Opened \(destination) in \(handler)."
        )
    }
}

enum RealtimeWebApplicationCapability {
    static let probes = [
        URL(string: "https://www.example.com/")!,
        URL(string: "http://www.example.com/")!,
    ]

    static func supports(
        _ application: RealtimeResolvedApplication,
        workspace: any RealtimeWebWorkspaceServicing
    ) async -> Bool {
        for probe in probes {
            if await workspace.application(application, canOpen: probe) {
                return true
            }
        }
        return false
    }
}

enum RealtimeBrowserApplicationCapability {
    private static let webBrowsingActivity =
        "NSUserActivityTypeBrowsingWeb"
    private static let htmlContentTypes: Set<String> = [
        "public.html",
        "public.xhtml",
        "org.ietf.mhtml",
    ]
    private static let htmlMIMETypes: Set<String> = [
        "text/html",
        "application/xhtml+xml",
    ]
    private static let htmlExtensions: Set<String> = [
        "html", "htm", "xhtml", "xht", "xhtm", "mhtml", "mht",
    ]

    static func recognizes(
        _ application: RealtimeResolvedApplication
    ) -> Bool {
        recognizes(
            bundleIdentifier: application.entry.bundleID,
            infoDictionary: Bundle(
                url: application.applicationURL
            )?.infoDictionary
        )
    }

    static func recognizes(
        bundleIdentifier: String,
        infoDictionary: [String: Any]?
    ) -> Bool {
        if RealtimeBrowserShortcutProfile.resolve(
            bundleIdentifier: bundleIdentifier
        ) != nil {
            return true
        }
        guard let infoDictionary,
              strings(infoDictionary["NSUserActivityTypes"]).contains(
                  webBrowsingActivity
              ),
              let documentTypes = infoDictionary["CFBundleDocumentTypes"]
                as? [[String: Any]]
        else {
            return false
        }
        return documentTypes.contains(where: isHTMLViewerDocumentType)
    }

    static func supports(
        _ application: RealtimeResolvedApplication,
        workspace: any RealtimeWebWorkspaceServicing
    ) async -> Bool {
        guard recognizes(application) else { return false }
        return await RealtimeWebApplicationCapability.supports(
            application,
            workspace: workspace
        )
    }

    static func defaultApplication(
        workspace: any RealtimeWebWorkspaceServicing
    ) async -> RealtimeResolvedApplication? {
        for probe in RealtimeWebApplicationCapability.probes {
            if let application = await workspace.defaultApplication(for: probe),
               recognizes(application)
            {
                return application
            }
        }
        return nil
    }

    private static func isHTMLViewerDocumentType(
        _ documentType: [String: Any]
    ) -> Bool {
        guard strings(documentType["CFBundleTypeRole"]).contains(where: {
            $0.caseInsensitiveCompare("Viewer") == .orderedSame
        }) else {
            return false
        }
        let contentTypes = normalizedStrings(
            documentType["LSItemContentTypes"]
        )
        let mimeTypes = normalizedStrings(
            documentType["CFBundleTypeMIMETypes"]
        )
        let extensions = normalizedStrings(
            documentType["CFBundleTypeExtensions"]
        )
        return !contentTypes.isDisjoint(with: htmlContentTypes)
            || !mimeTypes.isDisjoint(with: htmlMIMETypes)
            || !extensions.isDisjoint(with: htmlExtensions)
    }

    private static func normalizedStrings(_ value: Any?) -> Set<String> {
        Set(strings(value).map {
            $0.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        })
    }

    private static func strings(_ value: Any?) -> [String] {
        if let string = value as? String {
            return [string]
        }
        return value as? [String] ?? []
    }
}

public struct SystemRealtimeSearchWebHandler: RealtimeSearchWebHandling {
    private let workspace: any RealtimeWebWorkspaceServicing
    private let dispatcher: any RealtimeWebSearchDispatching

    public init(
        workspace: any RealtimeWebWorkspaceServicing =
            NSWorkspaceWebService(),
        foregroundService: any AppForegroundServicing =
            SystemAppForegroundService(),
        browser: any RealtimeBrowserInteractionControlling =
            ComputerUseBrowserInteractionController()
    ) {
        self.workspace = workspace
        let browserCommandHandler = SystemRealtimeBrowserCommandHandler(
            workspace: workspace,
            foregroundService: foregroundService,
            runtimeInspector: NSWorkspaceRealtimeBrowserRuntimeInspector(),
            keyPressService: SystemTargetedKeyPressService()
        )
        dispatcher = SystemRealtimeWebSearchDispatcher(
            browserCommandHandler: browserCommandHandler,
            browser: browser
        )
    }

    init(
        workspace: any RealtimeWebWorkspaceServicing,
        dispatcher: any RealtimeWebSearchDispatching
    ) {
        self.workspace = workspace
        self.dispatcher = dispatcher
    }

    public func searchWeb(
        _ arguments: SearchWebArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> SearchWebResult {
        guard arguments.windowID == nil else {
            throw RealtimeDirectHandlerError.invalidApplicationContext
        }
        guard !arguments.query.trimmingCharacters(
            in: .whitespacesAndNewlines
        ).isEmpty else {
            throw RealtimeDirectHandlerError.emptySearchQuery
        }

        let selectedApplication: RealtimeResolvedApplication
        if let bundleID = arguments.bundleID {
            guard let application,
                  application.matches(bundleIdentifier: bundleID)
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
            selectedApplication = application
        } else {
            guard application == nil else {
                throw RealtimeDirectHandlerError.invalidApplicationContext
            }
            guard let defaultApplication =
                await RealtimeBrowserApplicationCapability.defaultApplication(
                    workspace: workspace
                )
            else {
                throw RealtimeDirectHandlerError.noDefaultWebHandler
            }
            selectedApplication = defaultApplication
        }

        try Task.checkCancellation()
        try await dispatcher.dispatch(
            query: arguments.query,
            application: selectedApplication
        )

        return SearchWebResult(
            state: .completed,
            message: "Submitted the web search in \(selectedApplication.entry.name)."
        )
    }
}

public struct ComputerUseBrowserInteractionController:
    RealtimeBrowserInteractionControlling
{
    private let service: ComputerUseService
    private let runtimeInspector: any RealtimeBrowserRuntimeInspecting
    private let keyPressService: any TargetedKeyPressServicing

    public init(service: ComputerUseService = ComputerUseService()) {
        self.service = service
        self.runtimeInspector = NSWorkspaceRealtimeBrowserRuntimeInspector()
        self.keyPressService = SystemTargetedKeyPressService()
    }

    init(
        service: ComputerUseService,
        runtimeInspector: any RealtimeBrowserRuntimeInspecting,
        keyPressService: any TargetedKeyPressServicing
    ) {
        self.service = service
        self.runtimeInspector = runtimeInspector
        self.keyPressService = keyPressService
    }

    public func pressKey(
        bundleIdentifier: String,
        key: String
    ) async throws {
        try Task.checkCancellation()
        let target = try await runningTarget(
            bundleIdentifier: bundleIdentifier
        )
        try Task.checkCancellation()
        do {
            try keyPressService.pressKey(
                key,
                processIdentifier: target.processIdentifier
            )
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        try Task.checkCancellation()
    }

    public func replaceFocusedText(
        bundleIdentifier: String,
        text: String
    ) async throws -> Bool {
        try Task.checkCancellation()
        let target = try await runningTarget(
            bundleIdentifier: bundleIdentifier
        )
        for attempt in 0..<3 {
            try Task.checkCancellation()
            do {
                let verified = try service.setFocusedValueOnProcess(
                    processIdentifier: target.processIdentifier,
                    value: text
                )
                try Task.checkCancellation()
                return verified
            } catch is CancellationError {
                throw CancellationError()
            } catch ComputerUseError.stateUnavailable(let message)
                where message == "The target app does not expose a focused accessibility element."
                    && attempt < 2
            {
                try await Task.sleep(for: .milliseconds(5))
            } catch {
                throw RealtimeDirectHandlerError.browserInteractionFailed
            }
        }
        throw RealtimeDirectHandlerError.browserInteractionFailed
    }

    public func submitSearch(
        bundleIdentifier: String,
        query _: String
    ) async throws -> Bool {
        try await pressKey(
            bundleIdentifier: bundleIdentifier,
            key: "return"
        )
        return true
    }

    private func runningTarget(
        bundleIdentifier: String
    ) async throws -> RealtimeBrowserRuntimeTarget {
        guard let target = await runtimeInspector.runningApplication(
            bundleIdentifier: bundleIdentifier
        ) else {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
        return target
    }
}

public struct NSWorkspaceWebService: RealtimeWebWorkspaceServicing {
    public init() {}

    public func defaultApplication(
        for url: URL
    ) async -> RealtimeResolvedApplication? {
        guard let applicationURL = NSWorkspace.shared
            .urlForApplication(toOpen: url)
        else {
            return nil
        }
        return Self.resolvedApplication(at: applicationURL)
    }

    static func resolvedApplication(
        bundleIdentifier: String
    ) -> RealtimeResolvedApplication? {
        guard let applicationURL = NSWorkspace.shared.urlForApplication(
            withBundleIdentifier: bundleIdentifier
        ),
              let application = resolvedApplication(at: applicationURL),
              application.entry.bundleID.caseInsensitiveCompare(
                  bundleIdentifier
              ) == .orderedSame
        else {
            return nil
        }
        return application
    }

    public func application(
        _ application: RealtimeResolvedApplication,
        canOpen url: URL
    ) async -> Bool {
        NSWorkspace.shared.urlsForApplications(toOpen: url).contains {
            candidateURL in
            if candidateURL.standardizedFileURL
                == application.applicationURL.standardizedFileURL
            {
                return true
            }
            return Bundle(url: candidateURL)?.bundleIdentifier?
                .caseInsensitiveCompare(application.entry.bundleID)
                == .orderedSame
        }
    }

    public func open(
        _ url: URL,
        with application: RealtimeResolvedApplication?
    ) async throws {
        try Task.checkCancellation()
        if let application {
            try await open(url, withApplicationAt: application.applicationURL)
        } else {
            try await openWithDefaultApplication(url)
        }
        try Task.checkCancellation()
    }

    private func openWithDefaultApplication(_ url: URL) async throws {
        let configuration = Self.openConfiguration()
        let bridge = NSWorkspaceOpenContinuation()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation {
                (continuation: CheckedContinuation<Void, any Error>) in
                guard bridge.install(continuation) else { return }
                NSWorkspace.shared.open(
                    url,
                    configuration: configuration
                ) { _, error in
                    bridge.complete(error: error)
                }
            }
        } onCancel: {
            bridge.cancel()
        }
    }

    private func open(
        _ url: URL,
        withApplicationAt applicationURL: URL
    ) async throws {
        let configuration = Self.openConfiguration()
        let bridge = NSWorkspaceOpenContinuation()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation {
                (continuation: CheckedContinuation<Void, any Error>) in
                guard bridge.install(continuation) else { return }
                NSWorkspace.shared.open(
                    [url],
                    withApplicationAt: applicationURL,
                    configuration: configuration
                ) { _, error in
                    bridge.complete(error: error)
                }
            }
        } onCancel: {
            bridge.cancel()
        }
    }

    private static func openConfiguration()
        -> NSWorkspace.OpenConfiguration
    {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        configuration.createsNewApplicationInstance = false
        return configuration
    }

    private static func resolvedApplication(
        at applicationURL: URL
    ) -> RealtimeResolvedApplication? {
        let bundle = Bundle(url: applicationURL)
        guard let bundleID = bundle?.bundleIdentifier,
              !bundleID.isEmpty
        else {
            return nil
        }
        let name = bundle?.object(
            forInfoDictionaryKey: "CFBundleDisplayName"
        ) as? String
            ?? bundle?.object(
                forInfoDictionaryKey: "CFBundleName"
            ) as? String
            ?? applicationURL.deletingPathExtension().lastPathComponent
        return RealtimeResolvedApplication(
            entry: AppCatalogEntry(name: name, bundleID: bundleID),
            applicationURL: applicationURL
        )
    }
}

final class NSWorkspaceOpenContinuation: @unchecked Sendable {
    private enum State {
        case awaitingContinuation
        case waiting(CheckedContinuation<Void, any Error>)
        case cancelled
        case finished
    }

    private let lock = NSLock()
    private var state: State = .awaitingContinuation

    func install(
        _ continuation: CheckedContinuation<Void, any Error>
    ) -> Bool {
        lock.lock()
        switch state {
        case .awaitingContinuation:
            state = .waiting(continuation)
            lock.unlock()
            return true
        case .cancelled:
            state = .finished
            lock.unlock()
            continuation.resume(throwing: CancellationError())
            return false
        case .waiting, .finished:
            lock.unlock()
            preconditionFailure("The continuation was installed twice.")
        }
    }

    func cancel() {
        let continuation: CheckedContinuation<Void, any Error>?
        lock.lock()
        switch state {
        case .awaitingContinuation:
            state = .cancelled
            continuation = nil
        case .waiting(let waiting):
            state = .finished
            continuation = waiting
        case .cancelled, .finished:
            continuation = nil
        }
        lock.unlock()
        continuation?.resume(throwing: CancellationError())
    }

    func complete(error: (any Error)?) {
        let continuation: CheckedContinuation<Void, any Error>?
        lock.lock()
        if case .waiting(let waiting) = state {
            state = .finished
            continuation = waiting
        } else {
            continuation = nil
        }
        lock.unlock()

        guard let continuation else { return }
        if error != nil {
            continuation.resume(
                throwing: RealtimeDirectHandlerError.openRejected
            )
        } else {
            continuation.resume(returning: ())
        }
    }
}

private extension RealtimeResolvedApplication {
    func matches(bundleIdentifier: String) -> Bool {
        entry.bundleID.caseInsensitiveCompare(bundleIdentifier)
            == .orderedSame
    }
}

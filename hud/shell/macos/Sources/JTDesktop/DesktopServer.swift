import Foundation

/// One request from JT's backend: a tool call, a context request, a capture of every display,
/// cancellation of the request with this id, or forgetting a thread that ended. Cancellation
/// leaves the original request to return its result. `thread` names the backend thread a call,
/// context or capture is for. `screen_context` on a context request says screen context is on.
/// `host_pid` on a call, context or capture names the HUD's process, as the attached JT.app named
/// itself; none while no JT.app is attached.
public struct DesktopServerRequest: Sendable, Equatable, Decodable {
    public let id: UInt64
    public let op: String
    public let tool: String?
    public let arguments: String?
    public let thread: String?
    public let screenContext: Bool?
    public let hostPID: pid_t?

    enum CodingKeys: String, CodingKey {
        case id
        case op
        case tool
        case arguments
        case thread
        case screenContext = "screen_context"
        case hostPID = "host_pid"
    }
}

/// An image in an answer: base64 data with its media type.
public struct DesktopServerImage: Sendable, Equatable, Codable {
    public let mimeType: String
    public let data: String

    public init(mimeType: String, data: String) {
        self.mimeType = mimeType
        self.data = data
    }

    enum CodingKeys: String, CodingKey {
        case mimeType = "mime_type"
        case data
    }
}

/// One display's screenshot with the monitor number and label it goes under.
public struct DesktopServerDisplay: Sendable, Equatable, Codable {
    public let monitor: MonitorReference
    public let image: DesktopServerImage

    public init(monitor: MonitorReference, image: DesktopServerImage) {
        self.monitor = monitor
        self.image = image
    }
}

/// A capture of every display: whether screenshots reach JT, every display's number and label,
/// and the screenshots taken. A display listed without a screenshot failed; why stays out of
/// prompts.
public struct DesktopServerDisplays: Sendable, Equatable, Codable {
    public let screenContext: ScreenContextState
    public let monitors: [MonitorReference]
    public let captured: [DesktopServerDisplay]

    public init(_ collection: DisplayCollection) {
        screenContext = collection.screenContextState
        monitors = collection.monitors
        captured = collection.capturedDisplays.map { display in
            DesktopServerDisplay(
                monitor: display.monitor,
                image: DesktopServerImage(
                    mimeType: CapturedDisplay.mimeType,
                    data: display.pngData.base64EncodedString()
                )
            )
        }
    }

    enum CodingKeys: String, CodingKey {
        case screenContext = "screen_context"
        case monitors
        case captured
    }
}

/// The answer to one request. A call answers with `output` (the tool's result, with `images`
/// beside it when it has any, such as a look's window) or `invalid_arguments` (guidance for a
/// correction); a context request with `context`; a capture of the displays with `displays`.
public struct DesktopServerResponse: Sendable, Equatable, Codable {
    public let id: UInt64
    public var output: String?
    public var images: [DesktopServerImage]?
    public var invalidArguments: String?
    public var context: String?
    public var displays: DesktopServerDisplays?
    public var error: String?

    public init(id: UInt64) {
        self.id = id
    }

    enum CodingKeys: String, CodingKey {
        case id
        case output
        case images
        case invalidArguments = "invalid_arguments"
        case context
        case displays
        case error
    }
}

public protocol DesktopRuntimeContextCollecting: Sendable {
    func collect(
        monitors: [MonitorReference],
        issues: [String],
        screenContext: ScreenContextState?
    ) async -> RuntimePromptContext
}

extension RealtimeRuntimeContextCollector: DesktopRuntimeContextCollecting {}

/// The desktop tools served to JT's backend, one JSON object per line on stdin and stdout.
/// Applications a call names are checked against the catalog JT last showed that thread's model;
/// one backend serves several threads at once (a conversation and its background tasks). Each
/// thread numbers the displays it captures for itself, and its runtime context names the numbers
/// and state of its last capture while screen context is on.
public actor DesktopServer {
    private let executor: any DesktopToolExecuting
    private let catalog: RealtimeAppCatalogCache
    private let collector: any DesktopRuntimeContextCollecting
    private let makeDisplayCapturer: @Sendable () -> any DisplayCapturing
    private let processes: JTProcesses
    private let askForAccessibility: (@Sendable () -> Void)?
    private let validator = DesktopToolCallValidator()
    // In-flight requests retain this slot, so finishing after `forget` cannot restore it.
    private final class ThreadState {
        var snapshot: RealtimeAppCatalogTurnSnapshot?
        var displays: DisplayContextCollector?
        var screen: (state: ScreenContextState, monitors: [MonitorReference])?
    }

    private var threads: [String: ThreadState] = [:]
    private var requests: [UInt64: Task<DesktopServerResponse, Never>] = [:]

    /// `askForAccessibility` has macOS ask the user for Accessibility when a tool failed without
    /// it; none where macOS would not name JT.
    public init(
        executor: any DesktopToolExecuting = DesktopToolExecutor(),
        catalog: RealtimeAppCatalogCache = RealtimeAppCatalogCache(),
        collector: any DesktopRuntimeContextCollecting = RealtimeRuntimeContextCollector(),
        displayCapturer: @escaping @Sendable () -> any DisplayCapturing = {
            ScreenCaptureKitDisplayCapturer()
        },
        processes: JTProcesses = .shared,
        askForAccessibility: (@Sendable () -> Void)? = nil
    ) {
        self.executor = executor
        self.catalog = catalog
        self.collector = collector
        self.makeDisplayCapturer = displayCapturer
        self.processes = processes
        self.askForAccessibility = askForAccessibility
    }

    public func handle(_ request: DesktopServerRequest) async -> DesktopServerResponse {
        var response = DesktopServerResponse(id: request.id)
        let thread = request.thread ?? ""
        if ["context", "call", "displays"].contains(request.op) {
            processes.name(host: request.hostPID)
        }
        switch request.op {
        case "context":
            do {
                response.context = try await context(
                    thread: thread,
                    screenContext: request.screenContext ?? false
                )
            } catch {
                response.error = "The desktop context could not be gathered."
            }
        case "call":
            let request = await call(
                tool: request.tool ?? "",
                arguments: request.arguments ?? "",
                thread: thread
            )
            response.output = request.output
            response.images = request.images.isEmpty ? nil : request.images
            response.invalidArguments = request.invalidArguments
        case "displays":
            response.displays = await displays(thread: thread)
        case "forget":
            threads[thread] = nil
        default:
            response.error = "Unknown operation."
        }
        return response
    }

    private func threadState(for thread: String) -> ThreadState {
        let state = threads[thread] ?? ThreadState()
        threads[thread] = state
        return state
    }

    private func context(thread: String, screenContext: Bool) async throws -> String {
        let state = threadState(for: thread)
        let snapshot = await catalog.refreshForTurn()
        state.snapshot = snapshot
        // Before the thread's first capture, screenshots are taken to reach JT.
        let screen = screenContext ? state.screen ?? (.enabled, []) : nil
        let runtime = await collector.collect(
            monitors: screen?.monitors ?? [],
            issues: [],
            screenContext: screen?.state
        )
        var blocks: [String] = []
        if let message = snapshot.systemMessage,
           !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        {
            blocks.append(message)
        }
        blocks.append(try runtime.rendered())
        return blocks.joined(separator: "\n\n")
    }

    private func displays(thread: String) async -> DesktopServerDisplays {
        let state = threadState(for: thread)
        let collector = state.displays ?? DisplayContextCollector(capturer: makeDisplayCapturer())
        state.displays = collector
        let collection = await collector.collect()
        // A cancelled capture's step never runs, so its context keeps the previous capture's.
        if !Task.isCancelled {
            state.screen = (collection.screenContextState, collection.monitors)
        }
        return DesktopServerDisplays(collection)
    }

    private func call(
        tool: String,
        arguments: String,
        thread: String
    ) async -> (output: String?, images: [DesktopServerImage], invalidArguments: String?) {
        let request: DesktopToolRequest
        do {
            request = try validator.validate(name: tool, arguments: arguments)
        } catch let error as DesktopToolValidationError {
            return (nil, [], error.argumentCorrectionMessage)
        } catch {
            return (nil, [], DesktopToolValidationError.invalidJSON.argumentCorrectionMessage)
        }

        var applications: [RealtimeResolvedApplication] = []
        if let bundleID = Self.bundleID(of: request) {
            let state = threadState(for: thread)
            let snapshot: RealtimeAppCatalogTurnSnapshot
            if let current = state.snapshot {
                snapshot = current
            } else {
                snapshot = await catalog.refreshForTurn()
                state.snapshot = snapshot
            }
            guard case .resolved(let application) = await catalog.validate(
                bundleIdentifier: bundleID,
                against: snapshot
            ) else {
                return (Self.encoded(Self.unavailableApplication(for: request)), [], nil)
            }
            applications = [application]
        }

        do {
            let result = try await executor.execute(
                request: request,
                context: DesktopToolExecutionContext(
                    resolvedApplications: applications
                )
            )
            if let askForAccessibility, let explained = result.explainingAccessibility {
                askForAccessibility()
                return (Self.encoded(explained), result.images, nil)
            }
            return (Self.encoded(result), result.images, nil)
        } catch {
            return (Self.encoded(Self.failure(for: request)), [], nil)
        }
    }

    private static func bundleID(of request: DesktopToolRequest) -> String? {
        switch request {
        case .openApp(let arguments): arguments.bundleID
        case .closeWindow(let arguments): arguments.bundleID
        case .browserAction(let arguments): arguments.bundleID
        case .openFile, .findFiles, .mediaControl, .reminders, .notes, .lookAtScreen: nil
        }
    }

    private static func unavailableApplication(
        for request: DesktopToolRequest
    ) -> DesktopToolResult {
        let message = "The selected app is no longer available."
        return switch request {
        case .openApp: .openApp(OpenAppResult(state: .failed, message: message))
        case .closeWindow: .closeWindow(CloseWindowResult(state: .failed, message: message))
        case .browserAction: .browserAction(BrowserActionResult(state: .failed, message: message))
        case .openFile: .openFile(OpenFileResult(state: .failed, message: message))
        case .findFiles:
            .findFiles(FileSearchResult(state: .failed, message: message, files: [], moreMatched: 0))
        case .mediaControl: .mediaControl(MediaControlResult(state: .failed, message: message))
        case .reminders: .reminders(RemindersResult(state: .failed, message: message))
        case .notes: .notes(NotesResult(state: .failed, message: message))
        case .lookAtScreen: .lookAtScreen(ScreenLookResult(state: .failed, message: message))
        }
    }

    private static func failure(for request: DesktopToolRequest) -> DesktopToolResult {
        let message = "The action was stopped before it finished."
        return switch request {
        case .openApp: .openApp(OpenAppResult(state: .failed, message: message))
        case .closeWindow: .closeWindow(CloseWindowResult(state: .failed, message: message))
        case .browserAction: .browserAction(BrowserActionResult(state: .failed, message: message))
        case .openFile: .openFile(OpenFileResult(state: .failed, message: message))
        case .findFiles:
            .findFiles(FileSearchResult(state: .failed, message: message, files: [], moreMatched: 0))
        case .mediaControl: .mediaControl(MediaControlResult(state: .failed, message: message))
        case .reminders: .reminders(RemindersResult(state: .failed, message: message))
        case .notes: .notes(NotesResult(state: .failed, message: message))
        case .lookAtScreen: .lookAtScreen(ScreenLookResult(state: .failed, message: message))
        }
    }

    private static func encoded(_ result: DesktopToolResult) -> String {
        (try? result.encodedString())
            ?? #"{"message":"The result could not be encoded.","state":"failed"}"#
    }

    /// The tools' definitions as JT's backend offers them.
    public static func toolsJSON() throws -> String {
        let tools = JSONValue.array(RootToolCatalog.all.map { tool in
            .object([
                "name": .string(tool.name),
                "description": .string(tool.description),
                "parameters": tool.parameters,
            ])
        })
        return try tools.encodedString(prettyPrinted: true) + "\n"
    }

    private func start(_ request: DesktopServerRequest) -> Task<DesktopServerResponse, Never> {
        let task = Task {
            let response = await handle(request)
            requests[request.id] = nil
            return response
        }
        requests[request.id] = task
        return task
    }

    private func cancel(_ id: UInt64) {
        requests[id]?.cancel()
    }

    private func cancelAll() {
        requests.values.forEach { $0.cancel() }
    }

    /// What becomes of the requests still running when no more can come.
    enum InputEnd { case finish, cancel }

    /// Serves requests from `input` until it closes, each answered on `output` as it finishes.
    public nonisolated func serve(
        input: FileHandle = .standardInput,
        output: FileHandle = .standardOutput
    ) async {
        await serve(lines: input.bytes.lines, output: output, whenInputEnds: .finish)
    }

    nonisolated func serve<Lines: AsyncSequence>(
        lines: Lines, output: FileHandle, whenInputEnds end: InputEnd
    ) async where Lines.Element == String {
        let writer = DesktopLineWriter(output: output)
        await withTaskGroup(of: Void.self) { group in
            do {
                for try await line in lines {
                    guard !line.isEmpty else { continue }
                    guard let request = try? JSONDecoder().decode(
                        DesktopServerRequest.self,
                        from: Data(line.utf8)
                    ) else {
                        continue
                    }
                    if request.op == "cancel" {
                        await self.cancel(request.id)
                        continue
                    }
                    let task = await self.start(request)
                    group.addTask {
                        let response = await task.value
                        await writer.write(response)
                    }
                }
            } catch {}
            if end == .cancel { await cancelAll() }
            await group.waitForAll()
        }
    }
}

actor DesktopLineWriter {
    private let output: FileHandle

    init(output: FileHandle) {
        self.output = output
    }

    func write(_ response: DesktopServerResponse) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        guard var data = try? encoder.encode(response) else { return }
        data.append(0x0A)
        // The reader may have gone meanwhile.
        try? output.write(contentsOf: data)
    }
}

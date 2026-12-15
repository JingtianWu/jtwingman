import CoreGraphics
import Foundation
import Testing
@testable import JTDesktop

private let hudPID: pid_t = 70_501
private let helperPID: pid_t = 70_502
private let notesPID: pid_t = 70_610
private let mailPID: pid_t = 70_620
private let stillImage = ScreenLookImage(pngData: Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]))

/// One window-server entry, as `CGWindowListCopyWindowInfo` lists it.
private func entry(
    _ id: Int,
    pid: pid_t,
    owner: String,
    title: String = "",
    layer: Int = 0,
    alpha: Double = 1,
    sharing: CGWindowSharingType = .readOnly,
    size: CGSize = CGSize(width: 800, height: 600)
) -> [String: Any] {
    [
        kCGWindowNumber as String: NSNumber(value: id),
        kCGWindowOwnerPID as String: NSNumber(value: pid),
        kCGWindowLayer as String: NSNumber(value: layer),
        kCGWindowAlpha as String: NSNumber(value: alpha),
        kCGWindowSharingState as String: NSNumber(value: sharing.rawValue),
        kCGWindowBounds as String: CGRect(origin: CGPoint(x: 40, y: 40), size: size)
            .dictionaryRepresentation as NSDictionary,
        kCGWindowOwnerName as String: owner,
        kCGWindowName as String: title,
    ]
}

private final class StandInWindows: ScreenLookWindowSource, @unchecked Sendable {
    private let records: [ScreenLookWindowRecord]
    private let names: [pid_t: String]
    private let lock = NSLock()
    private var listings = 0

    init(_ entries: [[String: Any]], names: [pid_t: String] = [:]) {
        records = ScreenLookWindowRecord.records(from: entries)
        self.names = names
    }

    func onScreenWindows() -> [ScreenLookWindowRecord] {
        lock.withLock { listings += 1 }
        return records
    }

    func applicationName(processIdentifier: pid_t) -> String? {
        names[processIdentifier]
    }

    var listed: Int { lock.withLock { listings } }
}

/// Answers each grant check in turn, repeating the last answer.
private final class StandInAccess: ScreenCaptureAccessChecking, @unchecked Sendable {
    private let lock = NSLock()
    private var answers: [Bool]

    init(_ answers: Bool...) {
        self.answers = answers
    }

    func isGranted() -> Bool {
        lock.withLock {
            answers.count > 1 ? answers.removeFirst() : answers[0]
        }
    }
}

private actor StandInCapturer: ScreenLookWindowCapturing {
    private var outcomes: [ScreenLookCapture]
    private(set) var captured: [ScreenLookWindow] = []

    init(_ outcomes: [ScreenLookCapture] = []) {
        self.outcomes = outcomes
    }

    func capture(_ window: ScreenLookWindow) -> ScreenLookCapture {
        captured.append(window)
        return outcomes.isEmpty ? .image(stillImage) : outcomes.removeFirst()
    }
}

/// Records every action the desktop tools could take on the user's apps.
private actor RecordingActions: RealtimeOpenAppHandling, RealtimeCloseWindowHandling,
    RealtimeOpenURLHandling, RealtimeSearchWebHandling, RealtimeBrowserCommandHandling,
    RealtimeExactWindowBrowserActionDispatching, RealtimeOpenFileHandling
{
    private(set) var actions: [String] = []

    func openApp(
        _ arguments: OpenAppArguments,
        application: RealtimeResolvedApplication
    ) async throws -> OpenAppResult {
        actions.append("open_app")
        return OpenAppResult(state: .completed, message: "Opened.")
    }

    func closeWindow(
        _ arguments: CloseWindowArguments,
        application: RealtimeResolvedApplication
    ) async throws -> CloseWindowResult {
        actions.append("close_window")
        return CloseWindowResult(state: .completed, message: "Closed.")
    }

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> OpenURLResult {
        actions.append("open_url")
        return OpenURLResult(state: .completed, message: "Opened.")
    }

    func openURL(
        _ arguments: OpenURLArguments,
        application: RealtimeResolvedApplication?,
        applicationRequirement: RealtimeOpenURLApplicationRequirement
    ) async throws -> OpenURLResult {
        actions.append("open_url")
        return OpenURLResult(state: .completed, message: "Opened.")
    }

    func searchWeb(
        _ arguments: SearchWebArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> SearchWebResult {
        actions.append("search_web")
        return SearchWebResult(state: .completed, message: "Searched.")
    }

    func performBrowserCommand(
        _ arguments: BrowserCommandArguments,
        application: RealtimeResolvedApplication?
    ) async throws -> BrowserActionResult {
        actions.append("browser_command")
        return BrowserActionResult(state: .completed, message: "Sent.")
    }

    func dispatch(
        _ arguments: BrowserActionArguments,
        application: RealtimeResolvedApplication
    ) async throws -> BrowserActionResult {
        actions.append("exact_window_browser_action")
        return BrowserActionResult(state: .completed, message: "Sent.")
    }

    func openFile(_ arguments: OpenFileArguments) async throws -> OpenFileResult {
        actions.append("open_file")
        return OpenFileResult(state: .completed, message: "Opened.")
    }
}

private func handler(
    _ windows: StandInWindows,
    access: StandInAccess = StandInAccess(true),
    capturer: StandInCapturer = StandInCapturer()
) -> SystemScreenLookHandler {
    SystemScreenLookHandler(
        windows: windows,
        access: access,
        capturer: capturer,
        ownProcesses: JTProcesses(helper: helperPID, host: hudPID)
    )
}

private func call(
    _ arguments: String, on server: DesktopServer, host: pid_t? = nil
) async throws -> DesktopServerResponse {
    var object: [String: Any] = [
        "id": 1, "op": "call", "tool": "look_at_screen", "arguments": arguments, "thread": "conversation",
    ]
    if let host { object["host_pid"] = host }
    return await server.handle(try JSONDecoder().decode(
        DesktopServerRequest.self,
        from: JSONSerialization.data(withJSONObject: object)
    ))
}

struct ScreenLookTests {
    /// Above the user's window sit the HUD's panel, the helper's window, the Dock, the Window
    /// Server, a menu-bar-level window, a transparent one and a 60-point one; the look skips them
    /// all and reports the window's app and title, the title on one line.
    @Test func picksTheTopmostWindowThatIsNotJTs() async throws {
        let windows = StandInWindows([
            entry(11, pid: hudPID, owner: "JT", title: "JT"),
            entry(12, pid: helperPID, owner: "jt-desktop"),
            entry(13, pid: 70_100, owner: "Dock"),
            entry(14, pid: 70_101, owner: "Window Server"),
            entry(15, pid: 70_102, owner: "Control Center", layer: 25),
            entry(16, pid: 70_103, owner: "Overlay", alpha: 0),
            entry(17, pid: 70_104, owner: "Badge", size: CGSize(width: 60, height: 60)),
            entry(18, pid: notesPID, owner: "Notes", title: "Trip\nplan  for\tMay"),
            entry(19, pid: mailPID, owner: "Mail", title: "Inbox"),
        ], names: [notesPID: "Notes"])
        let capturer = StandInCapturer()

        let result = try await handler(windows, capturer: capturer).look(LookAtScreenArguments())

        #expect(await capturer.captured.map(\.windowID) == [18])
        #expect(result == ScreenLookResult(
            state: .completed,
            message: "Captured the topmost window.",
            app: "Notes",
            title: "Trip plan for May",
            image: stillImage
        ))
    }

    /// A window marked not shareable is left out and the next one is looked at; a read-only
    /// shared window is an ordinary window.
    @Test func skipsWindowsThatAreNotShareable() async throws {
        let windows = StandInWindows([
            entry(21, pid: 70_700, owner: "Passwords", title: "Vault", sharing: .none),
            entry(22, pid: mailPID, owner: "Mail", title: "Inbox", sharing: .readOnly),
            entry(23, pid: notesPID, owner: "Notes"),
        ])
        let capturer = StandInCapturer()

        let result = try await handler(windows, capturer: capturer).look(LookAtScreenArguments())

        #expect(await capturer.captured.map(\.windowID) == [22])
        #expect(result.app == "Mail")
        #expect(result.title == "Inbox")
    }

    /// A look through the helper captures one window and acts on nothing: no app is opened,
    /// activated or closed, no browser is driven and no file is opened.
    @Test func lookingActsOnNothing() async throws {
        let actions = RecordingActions()
        let capturer = StandInCapturer()
        let executor = DesktopToolExecutor(
            openAppHandler: actions,
            closeWindowHandler: actions,
            openURLHandler: actions,
            searchWebHandler: actions,
            browserCommandHandler: actions,
            exactWindowBrowserActionDispatcher: actions,
            openFileHandler: actions,
            screenLookHandler: handler(
                StandInWindows([entry(31, pid: notesPID, owner: "Notes", title: "Plan")]),
                capturer: capturer
            )
        )

        let response = try await call(#"{"question":"What is the plan?"}"#, on: DesktopServer(executor: executor))

        #expect(response.output == #"{"app":"Notes","message":"Captured the topmost window.","state":"completed","title":"Plan"}"#)
        #expect(response.images == [DesktopServerImage(
            mimeType: "image/png",
            data: stillImage.pngData.base64EncodedString()
        )])
        #expect(await capturer.captured.map(\.windowID) == [31])
        #expect(await actions.actions.isEmpty)
    }

    /// Without the grant the look answers "permission required" before listing or capturing
    /// anything; it never asks for the grant.
    @Test func aMissingGrantIsPermissionRequiredWithoutCapturing() async throws {
        let windows = StandInWindows([entry(41, pid: notesPID, owner: "Notes")])
        let capturer = StandInCapturer()

        let result = try await handler(windows, access: StandInAccess(false), capturer: capturer)
            .look(LookAtScreenArguments())

        #expect(result.state == .permissionRequired)
        #expect(result.image == nil)
        #expect(windows.listed == 0)
        #expect(await capturer.captured.isEmpty)
    }

    /// A grant refused or revoked during the capture is "permission required" too; any other
    /// failure, or the capture's deadline passing, is a plain failure with no image.
    @Test(arguments: [
        (ScreenLookCapture.permissionDenied, true, ScreenLookResultState.permissionRequired),
        (ScreenLookCapture.failed, false, ScreenLookResultState.permissionRequired),
        (ScreenLookCapture.failed, true, ScreenLookResultState.failed),
        (ScreenLookCapture.timedOut, true, ScreenLookResultState.failed),
    ])
    func aFailedCaptureSaysWhy(
        capture: ScreenLookCapture,
        grantedAfterwards: Bool,
        expected: ScreenLookResultState
    ) async throws {
        let result = try await handler(
            StandInWindows([entry(51, pid: notesPID, owner: "Notes", title: "Plan")]),
            access: StandInAccess(true, grantedAfterwards),
            capturer: StandInCapturer([capture])
        ).look(LookAtScreenArguments())

        #expect(result.state == expected)
        #expect(result.image == nil)
        #expect(result.app == nil)
    }

    @Test func withNoWindowToLookAtNothingIsCaptured() async throws {
        let capturer = StandInCapturer()
        let result = try await handler(
            StandInWindows([entry(61, pid: hudPID, owner: "JT"), entry(62, pid: 70_100, owner: "Dock")]),
            capturer: capturer
        ).look(LookAtScreenArguments())

        #expect(result.state == .failed)
        #expect(await capturer.captured.isEmpty)
    }

    /// Each look checks the grant and captures a fresh frame; nothing is kept between looks.
    @Test func eachLookChecksTheGrantAndCapturesAgain() async throws {
        let capturer = StandInCapturer()
        let look = handler(
            StandInWindows([entry(71, pid: notesPID, owner: "Notes")]),
            access: StandInAccess(true, true, false),
            capturer: capturer
        )

        let first = try await look.look(LookAtScreenArguments())
        let second = try await look.look(LookAtScreenArguments())
        let third = try await look.look(LookAtScreenArguments())

        #expect([first.state, second.state, third.state] == [.completed, .completed, .permissionRequired])
        #expect(await capturer.captured.map(\.windowID) == [71, 71])
    }

    /// The HUD's process is the one the backend's latest request names, as the attached JT.app
    /// named itself; a request that names none, while no JT.app is attached, leaves only the
    /// helper out.
    @Test func theHUDIsTheProcessTheBackendNames() async throws {
        let processes = JTProcesses(helper: helperPID)
        let capturer = StandInCapturer()
        let look = SystemScreenLookHandler(
            windows: StandInWindows([
                entry(21, pid: hudPID, owner: "JT"),
                entry(22, pid: notesPID, owner: "Notes"),
            ]),
            access: StandInAccess(true),
            capturer: capturer,
            ownProcesses: processes
        )
        let server = DesktopServer(
            executor: DesktopToolExecutor(screenLookHandler: look), processes: processes)

        _ = try await call("{}", on: server, host: hudPID)
        let named = processes.current
        _ = try await call("{}", on: server)

        #expect(named == [hudPID, helperPID])
        #expect(processes.current == [helperPID])
        #expect(await capturer.captured.map(\.windowID) == [22, 21])
    }

    /// A question is optional text of 1 to 4096 characters; nothing else is taken, and a refused
    /// call captures nothing.
    @Test(arguments: [
        #"{"question":""}"#,
        #"{"question":3}"#,
        #"{"question":null}"#,
        #"{"question":"\#(String(repeating: "a", count: 4097))"}"#,
        #"{"window_id":4}"#,
    ])
    func aLookTakesOnlyAShortQuestion(arguments: String) async throws {
        let capturer = StandInCapturer()
        let server = DesktopServer(executor: DesktopToolExecutor(screenLookHandler: handler(
            StandInWindows([entry(81, pid: notesPID, owner: "Notes")]),
            capturer: capturer
        )))

        let response = try await call(arguments, on: server)

        #expect(response.output == nil)
        #expect(response.invalidArguments != nil)
        #expect(await capturer.captured.isEmpty)
    }

    @Test(arguments: ["{}", #"{"question":"\#(String(repeating: "a", count: 4096))"}"#])
    func aLookWithOrWithoutAQuestionCaptures(arguments: String) async throws {
        let capturer = StandInCapturer()
        let server = DesktopServer(executor: DesktopToolExecutor(screenLookHandler: handler(
            StandInWindows([entry(91, pid: notesPID, owner: "Notes")]),
            capturer: capturer
        )))

        let response = try await call(arguments, on: server)

        #expect(response.invalidArguments == nil)
        #expect(response.images?.count == 1)
        #expect(await capturer.captured.map(\.windowID) == [91])
    }
}

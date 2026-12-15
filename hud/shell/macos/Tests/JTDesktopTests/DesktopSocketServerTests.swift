import AppKit
import Foundation
import Security
import Testing
@testable import JTDesktop
@testable import JTWingmanComputerUse

/// Answers `open_file` at once, and holds `find_files` until it is cancelled.
private actor SocketExecutor: DesktopToolExecuting {
    private(set) var held = 0
    private(set) var cancelled = 0

    func execute(
        request: DesktopToolRequest, context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult {
        if case .findFiles = request {
            held += 1
            do { try await Task.sleep(for: .seconds(60)) } catch {
                cancelled += 1
                throw error
            }
        }
        return .openFile(OpenFileResult(state: .completed, message: "Opened."))
    }
}

private struct RefusingExecutor: DesktopToolExecuting {
    let result: DesktopToolResult
    func execute(
        request: DesktopToolRequest, context: DesktopToolExecutionContext
    ) async throws -> DesktopToolResult { result }
}

private final class Count: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func add() { lock.withLock { count += 1 } }
    var value: Int { lock.withLock { count } }
}

private final class Verdicts: @unchecked Sendable {
    private let lock = NSLock()
    private var verdicts: [Bool] = []
    func set(_ new: [Bool]) { lock.withLock { verdicts = new } }
    var value: [Bool] { lock.withLock { verdicts } }
}

struct DesktopSocketServerTests {
    private static let openFile =
        #"{"id":1,"op":"call","tool":"open_file","arguments":"{\"path\":\"/tmp/file.txt\"}"}"# + "\n"
    private static let findFiles =
        #"{"id":1,"op":"call","tool":"find_files","arguments":"{\"name\":\"a\"}"}"# + "\n"

    private func path() -> String {
        FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString.prefix(8)).sock").path
    }

    private func connect(_ path: String) -> Int32 {
        let connection = socket(AF_UNIX, SOCK_STREAM, 0)
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: Array(path.utf8)) }
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(connection, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        #expect(connected == 0)
        var limit = timeval(tv_sec: 10, tv_usec: 0)
        setsockopt(connection, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size))
        return connection
    }

    private func send(_ line: String, to connection: Int32) {
        let bytes = Array(line.utf8)
        #expect(write(connection, bytes, bytes.count) == bytes.count)
    }

    /// What the next read gives: an answer's line, or nothing once the helper closed.
    private func read(_ connection: Int32) -> String {
        var buffer = [UInt8](repeating: 0, count: 4096)
        let count = Darwin.read(connection, &buffer, buffer.count)
        return String(decoding: buffer[..<max(count, 0)], as: UTF8.self)
    }

    /// A second connection is answered while the first waits, under the same request id, and what
    /// a closed connection asked for stops.
    @Test func connectionsAreServedApartAndAClosedOnesWorkStops() async throws {
        let path = path()
        defer { unlink(path) }
        let executor = SocketExecutor()
        try DesktopSocketServer(
            path: path, admits: { _ in true }, makeServer: { DesktopServer(executor: executor) }
        ).start()
        var status = stat()
        #expect(stat(path, &status) == 0 && status.st_mode & 0o777 == 0o600)

        let waiting = connect(path), other = connect(path)
        defer { close(other) }
        send(Self.findFiles, to: waiting)
        while await executor.held == 0 { try await Task.sleep(for: .milliseconds(10)) }
        send(Self.openFile, to: other)
        #expect(read(other) == #"{"id":1,"output":"{\"message\":\"Opened.\",\"state\":\"completed\"}"}"# + "\n")
        #expect(await executor.cancelled == 0)

        close(waiting)
        for _ in 0..<500 where await executor.cancelled == 0 { try await Task.sleep(for: .milliseconds(10)) }
        #expect(await executor.cancelled == 1)
    }

    /// A process that is not the backend is served nothing.
    @Test func anotherProcessIsNotServed() throws {
        let path = path()
        defer { unlink(path) }
        try DesktopSocketServer(path: path, admits: { _ in false }, makeServer: { DesktopServer() }).start()
        let connection = connect(path)
        defer { close(connection) }
        #expect(read(connection) == "")
    }

    /// The rule a signed helper holds its peer to is one macOS understands.
    @Test func theBackendsRequirementIsWellFormed() {
        var rule: SecRequirement?
        let status = SecRequirementCreateWithString(
            DesktopPeer.requirement(team: "ABCDE12345") as CFString, [], &rule)
        #expect(status == errSecSuccess)
    }

    /// The peer is judged by the code the kernel says is running, here this test's own.
    @Test func aPeerIsJudgedByItsOwnSignature() throws {
        var code: SecCode?
        var file: SecStaticCode?
        var designated: SecRequirement?
        var text: CFString?
        #expect(SecCodeCopySelf([], &code) == errSecSuccess)
        #expect(SecCodeCopyStaticCode(try #require(code), [], &file) == errSecSuccess)
        #expect(SecCodeCopyDesignatedRequirement(try #require(file), [], &designated) == errSecSuccess)
        #expect(SecRequirementCopyString(try #require(designated), [], &text) == errSecSuccess)
        let path = path()
        defer { unlink(path) }
        let judged = Verdicts()
        let own = try #require(text) as String
        try DesktopSocketServer(
            path: path,
            admits: { connection in
                judged.set([
                    DesktopPeer.peer(of: connection, meets: own),
                    DesktopPeer.peer(of: connection, meets: DesktopPeer.requirement(team: "ABCDE12345")),
                ])
                return false
            },
            makeServer: { DesktopServer() }
        ).start()
        let connection = connect(path)
        defer { close(connection) }
        #expect(read(connection) == "")
        #expect(judged.value == [true, false])
    }

    /// A tool that failed for want of Accessibility has macOS ask, and says what the dialog cannot;
    /// any other failure, and a helper macOS would not name JT for, asks nothing.
    @Test func accessibilityIsAskedForOnlyWhenAToolNeededIt() async {
        func run(_ message: String, asks: Bool) async -> (output: String?, asked: Int) {
            let count = Count()
            let ask: @Sendable () -> Void = { count.add() }
            let refused = DesktopToolResult.mediaControl(
                MediaControlResult(state: .failed, message: message))
            let server = DesktopServer(
                executor: RefusingExecutor(result: refused), askForAccessibility: asks ? ask : nil)
            let response = await server.handle(DesktopServerRequest(
                id: 1, op: "call", tool: "media_control", arguments: #"{"action":"next"}"#,
                thread: nil, screenContext: nil, hostPID: nil))
            return (response.output, count.value)
        }
        let refusal = "Accessibility permission is required to press the media keys."

        let asked = await run(refusal, asks: true)
        #expect(asked.asked == 1)
        #expect(asked.output?.contains("macOS asks the user to allow JT.") == true)
        let other = await run("Nothing is playing.", asks: true)
        #expect(other.asked == 0)
        #expect(other.output == #"{"message":"Nothing is playing.","state":"failed"}"#)
        let silent = await run(refusal, asks: false)
        #expect(silent.output == #"{"message":"\#(refusal)","state":"failed"}"#)
    }

    /// Every message's context asks which window is in front. Without Accessibility it reads
    /// nothing of the front app, as the read itself would have macOS ask the user.
    @Test func theFocusedWindowIsNotReadWithoutAccessibility() {
        func reads(trusted: Bool) -> Int {
            let count = Count()
            let inspector = SystemComputerUseWindowInspector(
                isProcessTrusted: { trusted },
                readFocusedWindow: { _ in
                    count.add()
                    return nil
                })
            _ = inspector.focusedWindow(processIdentifier: getpid())
            return count.value
        }
        #expect(reads(trusted: false) == 0)
        #expect(reads(trusted: true) == (NSRunningApplication(processIdentifier: getpid()) == nil ? 0 : 1))
    }
}

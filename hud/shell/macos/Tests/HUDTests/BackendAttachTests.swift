import Darwin
import XCTest
@testable import HUD

/// The shell attaches to the backend running on the data folder instead of running its own: a
/// page load or a quit ends only the shell's connection, and only development starts a backend,
/// detached, when none answers. A stand-in for `codex-app-server` plays both parts:
/// `--listen unix://` runs until killed, and `attach` answers only while it runs, echoing each
/// line.
final class BackendAttachTests: XCTestCase {
    private var root: URL!
    private var folders: BackendFolders!
    private var executable: URL!
    private var backends: [Backend] = []

    private static let standIn = """
        #!/bin/sh
        running() { [ -f "$CODEX_HOME/backend.pid" ] && kill -0 "$(cat "$CODEX_HOME/backend.pid")" 2>/dev/null; }
        case "$1" in
        attach)
          running || { echo "no backend answers" >&2; exit 1; }
          while IFS= read -r line; do printf 'echo:%s\\n' "$line"; done
          exit 0 ;;
        --listen)
          echo "listen $2 $(pwd -P)" >> "$CODEX_HOME/starts"
          echo $$ > "$CODEX_HOME/backend.pid"
          exec sleep 120 ;;
        esac
        exit 2
        """

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("jt-backend-attach-\(UUID().uuidString)", isDirectory: true)
        let working = root.appendingPathComponent("home", isDirectory: true)
        try FileManager.default.createDirectory(at: working, withIntermediateDirectories: true)
        folders = BackendFolders(data: root.appendingPathComponent("data", isDirectory: true), working: working)
        executable = root.appendingPathComponent("codex-app-server")
        try Self.standIn.write(to: executable, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: executable.path)
    }

    override func tearDownWithError() throws {
        backends.forEach { $0.stop() }
        if let pid = backendPID() { kill(pid, SIGTERM) }
        try? FileManager.default.removeItem(at: root)
    }

    func testDevelopmentStartsOneDetachedBackendOnlyWhenNoneAnswers() throws {
        let shell = backend(.development)
        // The page's first line goes out before the backend is up, and is not lost.
        let attached = expectation(description: "attached")
        let echoed = expectation(description: "the queued line comes back")
        shell.attach(onLine: { line in if line == "echo:early" { echoed.fulfill() } }) { error in
            XCTAssertNil(error)
            attached.fulfill()
        }
        shell.send("early")
        wait(for: [attached, echoed], timeout: 10, enforceOrder: true)

        let workingFolder = try XCTUnwrap(realpath(folders.working.path, nil).map { pointer in
            defer { free(pointer) }
            return String(cString: pointer)
        })
        XCTAssertEqual(starts(), ["listen unix:// \(workingFolder)"])
        let pid = try XCTUnwrap(backendPID())
        // Outside the shell's session and process group: the terminal's signals and the shell's
        // end do not reach it.
        XCTAssertNotEqual(getsid(pid), getsid(0))
        XCTAssertNotEqual(getpgid(pid), getpgrp())

        // Another shell, or the next page load, finds it answering and starts none.
        attach(backend(.development))
        XCTAssertEqual(starts(), ["listen unix:// \(workingFolder)"])
    }

    func testTheShellStartsNoBackendWhenOneAnswers() throws {
        let running = Process()
        running.executableURL = executable
        running.arguments = ["--listen", "unix://"]
        running.environment = ProcessInfo.processInfo.environment.merging(["CODEX_HOME": folders.data.path]) { $1 }
        try FileManager.default.createDirectory(at: folders.data, withIntermediateDirectories: true)
        try running.run()
        defer { running.terminate() }
        try waitUntil("the backend runs") { self.backendPID() != nil }

        let shell = backend(.development)
        let echoed = expectation(description: "a line goes through")
        attach(shell) { line in if line == "echo:hello" { echoed.fulfill() } }
        shell.send("hello")
        wait(for: [echoed], timeout: 10)
        XCTAssertEqual(starts().count, 1, "only the backend already running")
    }

    func testTheAppNeverStartsABackend() {
        let shell = backend(.agent, pacing: Backend.Pacing(interval: 0.1, deadline: 1))
        let failed = expectation(description: "attaching gives up")
        shell.attach(onLine: { _ in }) { error in
            XCTAssertEqual(error as? Backend.AttachError, .noAnswer(seconds: 1))
            failed.fulfill()
        }
        wait(for: [failed], timeout: 10)
        XCTAssertEqual(starts(), [])
        XCTAssertNil(backendPID())
    }

    func testAPageLoadAndAQuitStopOnlyTheRelay() throws {
        let shell = backend(.development)
        attach(shell)
        let backend = try XCTUnwrap(backendPID())
        let firstRelay = try XCTUnwrap(shell.relayProcessIdentifier)

        // A page load: a new connection; the old relay ends and the backend stays.
        let echoed = expectation(description: "the new connection carries lines")
        attach(shell) { line in if line == "echo:again" { echoed.fulfill() } }
        shell.send("again")
        wait(for: [echoed], timeout: 10)
        let secondRelay = try XCTUnwrap(shell.relayProcessIdentifier)
        XCTAssertNotEqual(firstRelay, secondRelay)
        try waitUntil("the old relay ends") { kill(firstRelay, 0) != 0 }
        XCTAssertEqual(kill(backend, 0), 0, "the backend keeps running after a page load")

        // A quit: the relay ends and the backend stays.
        shell.stop()
        try waitUntil("the relay ends") { kill(secondRelay, 0) != 0 }
        XCTAssertNil(shell.relayProcessIdentifier)
        XCTAssertEqual(kill(backend, 0), 0, "the backend keeps running after a quit")
        XCTAssertEqual(starts().count, 1)
    }

    /// A backend that does not take JT.app's own connection, as after JT.app was replaced while it
    /// ran, is read over the relay, and the page is told that nothing it sends will count.
    func testTheRelayIsWhatIsLeftWhenTheBackendDoesNotKnowTheApp() throws {
        attach(backend(.development))
        let shell = Backend(
            executable: executable, folders: folders, mode: .agent,
            pacing: Backend.Pacing(interval: 0.1, deadline: 10), actsForUser: true)
        backends.append(shell)
        var told: [NSDictionary] = []
        let echoed = expectation(description: "the relay carries lines")
        attach(shell) { line in
            if line == "echo:hello" { return echoed.fulfill() }
            if let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? NSDictionary {
                told.append(message)
            }
        }
        XCTAssertNotNil(shell.relayProcessIdentifier)
        shell.send("hello")
        wait(for: [echoed], timeout: 10)
        XCTAssertEqual(told.map { $0["method"] as? String }, ["warning"])
        XCTAssertEqual((told.first?["params"] as? NSDictionary)?["threadId"] as? NSNull, NSNull())
    }

    // MARK: - Helpers

    private func backend(
        _ mode: BackendMode, pacing: Backend.Pacing = Backend.Pacing(interval: 0.1, deadline: 10)
    ) -> Backend {
        let backend = Backend(executable: executable, folders: folders, mode: mode, pacing: pacing)
        backends.append(backend)
        return backend
    }

    private func attach(_ backend: Backend, onLine: @escaping (String) -> Void = { _ in }) {
        let attached = expectation(description: "attached")
        backend.attach(onLine: onLine) { error in
            XCTAssertNil(error)
            attached.fulfill()
        }
        wait(for: [attached], timeout: 10)
    }

    private func starts() -> [String] {
        let file = folders.data.appendingPathComponent("starts")
        guard let text = try? String(contentsOf: file, encoding: .utf8) else { return [] }
        return text.split(separator: "\n").map(String.init)
    }

    private func backendPID() -> pid_t? {
        let file = folders.data.appendingPathComponent("backend.pid")
        guard let text = try? String(contentsOf: file, encoding: .utf8) else { return nil }
        return pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    private func waitUntil(_ what: String, _ condition: @escaping () -> Bool) throws {
        let deadline = Date().addingTimeInterval(10)
        while !condition() {
            guard Date() < deadline else {
                XCTFail("timed out waiting until \(what)")
                throw CancellationError()
            }
            RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        }
    }
}

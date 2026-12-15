import XCTest
@testable import HUD

final class DesktopHelperHostTests: XCTestCase {
    private var folder: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory
            .appendingPathComponent(String(UUID().uuidString.prefix(8)), isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: folder)
    }

    /// A stand-in helper that records its arguments at each start, then runs `then`.
    private func standIn(then: String) throws -> URL {
        let helper = folder.appendingPathComponent("jt-desktop")
        try """
        #!/bin/sh
        echo "$@" >> "\(folder.path)/starts"
        \(then)
        """.write(to: helper, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: helper.path)
        return helper
    }

    private func lines(_ name: String) -> [String] {
        ((try? String(contentsOf: folder.appendingPathComponent(name), encoding: .utf8)) ?? "")
            .split(separator: "\n").map(String.init)
    }

    private func wait(for condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(10)
        while !condition(), Date() < deadline { usleep(20_000) }
    }

    /// The helper serves on its socket in a folder only the user opens, and ends with JT.
    func testTheHelperRunsOnItsSocketUntilJTStops() throws {
        let helper = try standIn(then: "/bin/cat > /dev/null; echo ended >> \"\(folder.path)/ends\"")
        let socket = DesktopHelperHost.socket(data: folder)

        let host = try XCTUnwrap(DesktopHelperHost.start(executable: helper, socket: socket, restartDelay: 0.05))
        wait { !lines("starts").isEmpty }

        XCTAssertEqual(host.socket, folder.appendingPathComponent("desktop/helper.sock").path)
        XCTAssertEqual(lines("starts"), ["serve \(socket.path)"])
        let mode = try FileManager.default.attributesOfItem(
            atPath: socket.deletingLastPathComponent().path)[.posixPermissions] as? Int
        XCTAssertEqual(mode, 0o700)
        host.stop()
        usleep(300_000)
        XCTAssertEqual(lines("starts").count, 1)
    }

    /// A helper that stops by itself is started again, for as long as JT runs.
    func testAStoppedHelperStartsAgain() throws {
        let helper = try standIn(then: "exit 3")
        let host = try XCTUnwrap(DesktopHelperHost.start(
            executable: helper, socket: DesktopHelperHost.socket(data: folder), restartDelay: 0.05))
        wait { lines("starts").count >= 3 }
        host.stop()
        XCTAssertGreaterThanOrEqual(lines("starts").count, 3)
    }

    /// The carried helper is beside the backend; development names its own.
    func testTheHelperIsTheCarriedOneUnlessNamed() {
        let backend = URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources/codex/bin/codex-app-server")
        let carried = "/Applications/JT.app/Contents/Resources/codex/bin/jt-desktop"
        XCTAssertEqual(DesktopHelperHost.helper(environment: [:], backend: backend).path, carried)
        XCTAssertEqual(
            DesktopHelperHost.helper(environment: ["JT_DESKTOP_HELPER": ""], backend: backend).path, carried)
        XCTAssertEqual(
            DesktopHelperHost.helper(environment: ["JT_DESKTOP_HELPER": "/tmp/jt-desktop"], backend: backend).path,
            "/tmp/jt-desktop")
    }
}

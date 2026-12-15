import XCTest
@testable import HUD

final class CuaDriverLaunchTests: XCTestCase {
    private let backend = URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources/codex/bin/codex-app-server")

    func testTheDriverIsCarriedBesideTheBackendUnlessNamed() {
        XCTAssertEqual(
            CuaDriverLaunch.driver(environment: [:], backend: backend),
            URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources/codex/bin/cua-driver"))
        XCTAssertEqual(
            CuaDriverLaunch.driver(environment: ["JT_CUA_DRIVER": "/tmp/cua-driver"], backend: backend),
            URL(fileURLWithPath: "/tmp/cua-driver"))
        XCTAssertEqual(
            CuaDriverLaunch.driver(environment: ["JT_CUA_DRIVER": ""], backend: backend),
            CuaDriverLaunch.driver(environment: [:], backend: backend))
    }

    func testTheSocketSitsInItsOwnFolderAndFitsASocketPath() {
        XCTAssertEqual(
            CuaDriverLaunch.socket(data: URL(fileURLWithPath: "/Users/someone/.jtwingman")),
            URL(fileURLWithPath: "/Users/someone/.jtwingman/cua/driver.sock"))
        XCTAssertNil(CuaDriverLaunch.socket(data: URL(fileURLWithPath: "/" + String(repeating: "a", count: 100))))
    }

    /// The daemon is JT's embedded child: its own permission window, scripts, update check and
    /// telemetry are off, the parent's own driver settings are not inherited, and it runs in the
    /// mode that refuses input to macOS's permission prompts.
    func testTheDaemonRunsEmbeddedWithoutScriptsOrUpdates() {
        let launch = CuaDriverLaunch.make(
            executable: URL(fileURLWithPath: "/JT.app/codex/bin/cua-driver"),
            cursorThemes: URL(fileURLWithPath: "/JT.app/cursor-themes"),
            socket: "/Users/someone/.jtwingman/cua/driver.sock",
            hostBundleID: "com.jtwingman.jt",
            hostPID: 42,
            inherited: [
                "PATH": "/usr/bin", "CUA_DRIVER_PERMISSION_MODE": "unrestricted",
                "CUA_DRIVER_DANGEROUSLY_BYPASS_APPROVALS": "1", "CUA_TELEMETRY_ENABLED": "1",
            ])

        XCTAssertEqual(launch.arguments, [
            "serve", "--embedded", "--parent-liveness-stdio", "--no-permissions-gate",
            "--socket", "/Users/someone/.jtwingman/cua/driver.sock",
            "--host-bundle-id", "com.jtwingman.jt",
            "--permission-mode", "standard",
            "--glide-ms", "550", "--idle-hide-ms", "30000",
            "--cursor-theme", "com.jtwingman.cursor",
        ])
        XCTAssertEqual(launch.environment, [
            "PATH": "/usr/bin",
            "CUA_DRIVER_EMBEDDED": "1",
            "CUA_DRIVER_HOST_BUNDLE_ID": "com.jtwingman.jt",
            "CUA_DRIVER_EMBEDDED_HOST_PID": "42",
            "CUA_DRIVER_PERMISSION_MODE": "standard",
            "CUA_DRIVER_DISABLE_RUN_SCRIPT": "1",
            "CUA_DRIVER_RS_UPDATE_CHECK": "false",
            "CUA_DRIVER_RS_TELEMETRY_ENABLED": "false",
            "CUA_DRIVER_CURSOR_THEME_DIR": "/JT.app/cursor-themes",
        ])
    }

    /// The daemon is asked for JT's cursor only when the app carries it, so it starts with its own
    /// otherwise, and never looks for themes where the user keeps theirs.
    func testTheDaemonShowsJTsCursorWhenTheAppCarriesIt() throws {
        let app = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        let themes = app.appendingPathComponent("cursor-themes", isDirectory: true)
        try FileManager.default.createDirectory(at: themes, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: app) }
        XCTAssertNil(CuaDriverLaunch.cursorThemes(app: nil))
        XCTAssertNil(CuaDriverLaunch.cursorThemes(app: app))

        let carried = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Resources/cursor-themes/com.jtwingman.cursor.cua-theme")
        try FileManager.default.copyItem(
            at: carried, to: themes.appendingPathComponent(carried.lastPathComponent))
        XCTAssertEqual(CuaDriverLaunch.cursorThemes(app: app)?.path, themes.path)

        let without = CuaDriverLaunch.make(
            executable: URL(fileURLWithPath: "/JT.app/codex/bin/cua-driver"),
            cursorThemes: nil,
            socket: "/tmp/driver.sock",
            hostBundleID: "com.jtwingman.jt",
            hostPID: 42,
            inherited: ["CUA_DRIVER_CURSOR_THEME_DIR": "/Users/someone/themes"])
        XCTAssertFalse(without.arguments.contains("--cursor-theme"))
        XCTAssertNil(without.environment["CUA_DRIVER_CURSOR_THEME_DIR"])
    }

    /// JT starts the daemon with exactly its arguments, and writes no driver settings into the
    /// user's home folder, where `.cua-driver/config.json` is the user's own.
    func testStartingTheDaemonWritesNothingIntoTheHomeFolder() throws {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        let home = folder.appendingPathComponent("home", isDirectory: true)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        // A stand-in driver that records the arguments it was started with, then runs until JT
        // closes its liveness pipe.
        let driver = folder.appendingPathComponent("cua-driver")
        let record = folder.appendingPathComponent("arguments")
        try """
        #!/bin/sh
        for argument in "$@"; do printf '%s\\n' "$argument"; done > "$STAND_IN_RECORD.part"
        /bin/mv "$STAND_IN_RECORD.part" "$STAND_IN_RECORD"
        exec /bin/cat > /dev/null
        """.write(to: driver, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: driver.path)
        let launch = CuaDriverLaunch.make(
            executable: driver,
            cursorThemes: nil,
            socket: folder.appendingPathComponent("data/cua/driver.sock").path,
            hostBundleID: "com.jtwingman.jt",
            hostPID: 42,
            inherited: ["HOME": home.path, "STAND_IN_RECORD": record.path])

        let host = try XCTUnwrap(CuaDriverHost.start(launch: launch))
        let deadline = Date().addingTimeInterval(10)
        while !FileManager.default.fileExists(atPath: record.path), Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        host.stop()

        let received = try String(contentsOf: record, encoding: .utf8)
            .split(separator: "\n").map(String.init)
        XCTAssertEqual(received, launch.arguments)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: home.path), [])
    }

    /// A data folder without a carried driver starts nothing, and the backend gets no socket.
    func testNoDriverStartsNothing() {
        let launch = CuaDriverLaunch.make(
            executable: URL(fileURLWithPath: "/nonexistent/cua-driver"),
            cursorThemes: nil,
            socket: "/tmp/jt-test/cua/driver.sock",
            hostBundleID: "com.jtwingman.jt",
            hostPID: 42,
            inherited: [:])
        XCTAssertNil(CuaDriverHost.start(launch: launch))
    }
}

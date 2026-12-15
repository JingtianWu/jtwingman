import XCTest

/// The background agent macOS runs JT's backend with, read from the plist JT.app carries in
/// `Contents/Library/LaunchAgents`.
final class BackendAgentPlistTests: XCTestCase {
    private static let label = "com.jtwingman.jt.backend"

    private func agentPlist() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Resources/LaunchAgents/\(Self.label).plist")
        let data = try Data(contentsOf: url)
        return try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
    }

    func testTheAgentRunsTheBundledBackendOnTheDataFoldersControlSocket() throws {
        let plist = try agentPlist()
        // The plist is found by its file name, which is its label.
        XCTAssertEqual(plist["Label"] as? String, Self.label)
        // Relative to JT.app, where packaging puts the backend; a bundled plist names no
        // absolute path.
        XCTAssertEqual(plist["BundleProgram"] as? String, "Contents/Resources/codex/bin/codex-app-server")
        XCTAssertNil(plist["Program"])
        XCTAssertEqual(plist["ProgramArguments"] as? [String], ["codex-app-server", "--listen", "unix://"])
    }

    func testMacOSStartsItAtLoginAndKeepsItAlive() throws {
        let plist = try agentPlist()
        XCTAssertEqual(plist["RunAtLoad"] as? Bool, true)
        XCTAssertEqual(plist["KeepAlive"] as? Bool, true)
        // Voice audio passes through the backend.
        XCTAssertEqual(plist["ProcessType"] as? String, "Interactive")
        // A crash loop backs off rather than respawning every second.
        XCTAssertEqual(plist["ThrottleInterval"] as? Int, 10)
    }

    func testAStopLeavesTheBackendTimeToShutDownGracefully() throws {
        // launchd sends SIGTERM and kills the backend this many seconds later; the backend sizes
        // its drain to finish, and write the usage still queued, before then.
        XCTAssertEqual(try agentPlist()["ExitTimeOut"] as? Int, 20)
    }

    func testFilesItCreatesAreTheUsersAloneAndItReadsNoInput() throws {
        let plist = try agentPlist()
        XCTAssertEqual(plist["Umask"] as? Int, 0o077)
        XCTAssertEqual(plist["StandardInPath"] as? String, "/dev/null")
    }

    func testItNamesNoFolderOfTheUsers() throws {
        // A plist inside JT.app cannot know the user's home: the backend itself, when launchd
        // starts it, works in the home folder and keeps its log in the data folder.
        let plist = try agentPlist()
        for key in ["WorkingDirectory", "StandardOutPath", "StandardErrorPath", "EnvironmentVariables"] {
            XCTAssertNil(plist[key], key)
        }
    }
}

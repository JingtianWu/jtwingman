import XCTest
@testable import HUD

final class BackendEnvironmentTests: XCTestCase {
    private let data = URL(fileURLWithPath: "/tmp/jt-data")

    /// A backend the shell starts gets JT's environment and its data folder; JT.app names itself
    /// on attaching, not through the environment.
    func testTheBackendGetsItsDataFolder() {
        let environment = Backend.environment(
            inherited: ["PATH": "/usr/bin"], added: [:], data: data)

        XCTAssertEqual(environment, ["PATH": "/usr/bin", "CODEX_HOME": "/tmp/jt-data"])
    }

    /// The shell's data folder and additions win over what it inherited.
    func testTheShellsDataFolderAndAdditionsWinOverInheritedOnes() {
        let environment = Backend.environment(
            inherited: ["CODEX_HOME": "/elsewhere", "RUST_LOG": "warn"],
            added: ["RUST_LOG": "info"],
            data: data)

        XCTAssertEqual(environment["CODEX_HOME"], "/tmp/jt-data")
        XCTAssertEqual(environment["RUST_LOG"], "info")
    }
}

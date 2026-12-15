import XCTest
@testable import HUD

final class HudLaunchTests: XCTestCase {
    private let app = URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources")

    func testTheAppAttachesToTheAgentsBackendAndShowsItsOwnPage() {
        XCTAssertEqual(
            HudLaunch.resolve(environment: [:], app: app),
            .success(HudLaunch(
                backend: URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources/codex/bin/codex-app-server"),
                backendMode: .agent,
                page: URL(string: "jt-hud://app/")!,
                pageRoot: URL(fileURLWithPath: "/Applications/JT.app/Contents/Resources/web", isDirectory: true))))
    }

    /// A backend named in the environment is a development run, even inside the app.
    func testTheEnvironmentOverridesTheAppsBackendAndPage() {
        XCTAssertEqual(
            HudLaunch.resolve(
                environment: ["JT_BACKEND": "/tmp/codex-app-server", "JT_PAGE": "http://127.0.0.1:5173/"], app: app),
            .success(HudLaunch(
                backend: URL(fileURLWithPath: "/tmp/codex-app-server"),
                backendMode: .development,
                page: URL(string: "http://127.0.0.1:5173/")!,
                pageRoot: nil)))
    }

    func testDevelopmentNamesTheBackendAndUsesTheDevServerPage() {
        XCTAssertEqual(
            HudLaunch.resolve(environment: ["JT_BACKEND": "/tmp/codex-app-server", "JT_PAGE": ""], app: nil),
            .success(HudLaunch(
                backend: URL(fileURLWithPath: "/tmp/codex-app-server"),
                backendMode: .development,
                page: URL(string: "http://127.0.0.1:5173/")!,
                pageRoot: nil)))
        XCTAssertEqual(HudLaunch.resolve(environment: ["JT_BACKEND": ""], app: nil), .failure(.noBackend))
    }
}

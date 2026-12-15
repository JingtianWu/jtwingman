import ServiceManagement
import XCTest
@testable import HUD

/// JT.app registers its background agent on launch, repairs a lost registration, offers Login
/// Items while macOS waits for approval, and restarts a backend of another build than the one
/// it carries. A stand-in plays macOS's service and `launchctl`; nothing here registers,
/// starts or opens anything on the Mac.
@MainActor
final class HudBackgroundAgentTests: XCTestCase {
    /// macOS's service as JT sees it: each call is recorded, and `register` gives the status
    /// macOS would.
    private final class StandInService: BackgroundAgentService {
        var status: SMAppService.Status
        var statusAfterRegister: SMAppService.Status
        var registerError: Error?
        private(set) var calls: [String] = []

        init(status: SMAppService.Status, statusAfterRegister: SMAppService.Status) {
            self.status = status
            self.statusAfterRegister = statusAfterRegister
        }

        func register() throws {
            calls.append("register")
            status = statusAfterRegister
            if let registerError { throw registerError }
        }

        func unregister() throws {
            calls.append("unregister")
            status = .notRegistered
        }
    }

    private struct OperationNotPermitted: Error {}

    private var launchctlCalls: [[String]] = []
    private var launchctlStatus: Int32 = 0
    private var loginItemsOpened = 0
    /// The build of the backend JT.app carries; every build reports the same version number.
    private var bundledBuild: String? = "0.154.0-0123456789ab-2026-10-27T16-00-00Z"
    private var bundledBuildReads = 0
    private let olderBuild = "0.154.0-fedcba987654-2026-10-20T09-30-00Z"

    private func agent(_ service: StandInService) -> HudBackgroundAgent {
        HudBackgroundAgent(
            service: service,
            launchctl: { [unowned self] arguments, done in
                self.launchctlCalls.append(arguments)
                done(self.launchctlStatus)
            },
            openLoginItems: { [unowned self] in self.loginItemsOpened += 1 },
            bundledBuild: { [unowned self] done in
                self.bundledBuildReads += 1
                done(self.bundledBuild)
            })
    }

    /// The page's `initialize` and the backend's answer, which names its build (`null` for a
    /// development build) and, as every build from this repo does, version 0.154.0.
    private func initialize(_ agent: HudBackgroundAgent, id: Int, backendBuild: String?) {
        let build = backendBuild.map { #""\#($0)""# } ?? "null"
        agent.pageSent(["id": id, "method": "initialize", "params": ["clientInfo": ["name": "jt-hud"]]])
        agent.backendSent(#"{"id":\#(id),"result":{"userAgent":"codex_cli_rs/0.154.0 (Mac OS 26.0.0; arm64) unknown","codexHome":"/tmp/jt","platformFamily":"unix","platformOs":"macos","buildId":\#(build)}}"#)
    }

    func testLaunchRegistersTheAgentAndMacOSRunsIt() {
        let service = StandInService(status: .notRegistered, statusAfterRegister: .enabled)
        let agent = agent(service)
        var changes: [HudBackgroundAgent.State] = []
        agent.onChange = { changes.append($0) }

        agent.start()

        XCTAssertEqual(service.calls, ["register"])
        XCTAssertEqual(service.status, .enabled)
        XCTAssertEqual(agent.state, .running)
        XCTAssertFalse(agent.awaitsApproval)
        XCTAssertEqual(changes, [.running])
        XCTAssertEqual(loginItemsOpened, 0)
    }

    func testARegistrationMacOSLostIsUnregisteredBeforeRegistering() {
        // `.notFound`: never registered, or the approval database was reset.
        let service = StandInService(status: .notFound, statusAfterRegister: .enabled)
        let agent = agent(service)

        agent.start()

        XCTAssertEqual(service.calls, ["unregister", "register"])
        XCTAssertEqual(agent.state, .running)
    }

    func testAnAgentAlreadyRunningIsRegisteredAgainWithoutBeingUnregistered() {
        let service = StandInService(status: .enabled, statusAfterRegister: .enabled)
        let agent = agent(service)

        agent.start()

        XCTAssertEqual(service.calls, ["register"])
        XCTAssertEqual(agent.state, .running)
    }

    func testWhileMacOSWaitsForApprovalLoginItemsIsOfferedUntilTheUserAllowsJT() {
        let service = StandInService(status: .notRegistered, statusAfterRegister: .requiresApproval)
        service.registerError = OperationNotPermitted()
        let agent = agent(service)
        defer { agent.stop() }
        var changes: [HudBackgroundAgent.State] = []
        agent.onChange = { changes.append($0) }

        agent.start()
        XCTAssertEqual(agent.state, .needsApproval)
        XCTAssertTrue(agent.awaitsApproval)

        agent.allowInLoginItems()
        XCTAssertEqual(loginItemsOpened, 1)

        // Still waiting: nothing changes.
        agent.checkStatus()
        XCTAssertEqual(changes, [.needsApproval])

        service.status = .enabled
        agent.checkStatus()
        XCTAssertEqual(agent.state, .running)
        XCTAssertFalse(agent.awaitsApproval)
        XCTAssertEqual(changes, [.needsApproval, .running])
    }

    func testTheStatusIsCheckedAgainWhileApprovalIsOutstanding() {
        let service = StandInService(status: .notRegistered, statusAfterRegister: .requiresApproval)
        let agent = agent(service)
        defer { agent.stop() }
        let running = expectation(description: "the agent runs once allowed")
        agent.onChange = { if $0 == .running { running.fulfill() } }

        agent.start()
        service.status = .enabled

        wait(for: [running], timeout: HudBackgroundAgent.approvalCheckInterval + 2)
    }

    func testAFailedRegistrationIsReportedWithoutOfferingLoginItems() {
        let service = StandInService(status: .notRegistered, statusAfterRegister: .notRegistered)
        service.registerError = OperationNotPermitted()
        let agent = agent(service)

        agent.start()

        XCTAssertEqual(agent.state, .notRegistered)
        XCTAssertFalse(agent.awaitsApproval)
        XCTAssertEqual(loginItemsOpened, 0)
    }

    func testABackendOfAnotherBuildWithTheSameVersionHasTheAgentRestarted() {
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        var restarts = 0
        agent.onRestarted = { restarts += 1 }
        agent.start()

        initialize(agent, id: 1, backendBuild: olderBuild)

        XCTAssertEqual(launchctlCalls, [["kickstart", "-k", "gui/\(getuid())/com.jtwingman.jt.backend"]])
        XCTAssertEqual(restarts, 1)
    }

    func testABackendNamingNoBuildHasTheAgentRestarted() {
        // A backend from before builds were named, or a development build left running.
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        var restarts = 0
        agent.onRestarted = { restarts += 1 }
        agent.start()

        agent.pageSent(["id": 1, "method": "initialize", "params": [:]])
        agent.backendSent(#"{"id":1,"result":{"userAgent":"codex_cli_rs/0.154.0 (Mac OS 26.0.0; arm64)","codexHome":"/tmp/jt","platformFamily":"unix","platformOs":"macos"}}"#)

        XCTAssertEqual(launchctlCalls.count, 1)
        XCTAssertEqual(restarts, 1)
    }

    func testABackendOfTheSameBuildKeepsRunning() {
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        var restarts = 0
        agent.onRestarted = { restarts += 1 }
        agent.start()

        initialize(agent, id: 1, backendBuild: bundledBuild)

        XCTAssertEqual(launchctlCalls, [])
        XCTAssertEqual(restarts, 0)
    }

    func testTheAgentIsRestartedAtMostOncePerLaunch() {
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        var restarts = 0
        agent.onRestarted = { restarts += 1 }
        agent.start()

        initialize(agent, id: 1, backendBuild: olderBuild)
        // The reloaded page's connection still finds the other build.
        initialize(agent, id: 1, backendBuild: olderBuild)

        XCTAssertEqual(launchctlCalls.count, 1)
        XCTAssertEqual(restarts, 1)
        XCTAssertEqual(bundledBuildReads, 1)
    }

    func testAFailedRestartLeavesThePageAsItIs() {
        launchctlStatus = 113
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        var restarts = 0
        agent.onRestarted = { restarts += 1 }
        agent.start()

        initialize(agent, id: 1, backendBuild: olderBuild)

        XCTAssertEqual(launchctlCalls.count, 1)
        XCTAssertEqual(restarts, 0)
    }

    func testOnlyTheAnswerToThePagesInitializeIsRead() {
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        agent.start()

        // An answer without the page's initialize before it, and one to another request.
        agent.backendSent(#"{"id":1,"result":{"userAgent":"codex_cli_rs/0.154.0 (Mac OS)"}}"#)
        agent.pageSent(["id": 2, "method": "initialize", "params": [:]])
        agent.backendSent(#"{"id":3,"result":{"userAgent":"codex_cli_rs/0.154.0 (Mac OS)"}}"#)
        XCTAssertEqual(launchctlCalls, [])

        agent.backendSent(#"{"id":2,"result":{"userAgent":"codex_cli_rs/0.154.0 (Mac OS)"}}"#)
        XCTAssertEqual(launchctlCalls.count, 1)
    }

    func testAnUnknownBundledBuildRestartsNothing() {
        // A JT.app carrying a development build of the backend, or one whose build couldn't be read.
        bundledBuild = nil
        let agent = agent(StandInService(status: .enabled, statusAfterRegister: .enabled))
        agent.start()

        initialize(agent, id: 1, backendBuild: olderBuild)
        initialize(agent, id: 2, backendBuild: nil)

        XCTAssertEqual(launchctlCalls, [])
    }

    func testTheBuildIsReadFromVersionOutput() {
        XCTAssertEqual(
            HudBackgroundAgent.build(versionOutput: "codex-app-server 0.154.0 (0.154.0-0123456789ab-2026-10-27T16-00-00Z)\n"),
            "0.154.0-0123456789ab-2026-10-27T16-00-00Z")
        // A development build names no build.
        XCTAssertNil(HudBackgroundAgent.build(versionOutput: "codex-app-server 0.154.0\n"))
        XCTAssertNil(HudBackgroundAgent.build(versionOutput: "codex-app-server 0.154.0 ()\n"))
        XCTAssertNil(HudBackgroundAgent.build(versionOutput: ""))
    }

    func testTheBundledBackendsBuildComesFromItsVersionFlag() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("jt-background-agent-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let backend = root.appendingPathComponent("codex-app-server")
        try """
            #!/bin/sh
            [ "$1" = "--version" ] && [ "$CODEX_HOME" = "\(root.path)/data" ] || exit 2
            echo "codex-app-server 9.8.7 (9.8.7-0123456789ab-2026-10-27T16-00-00Z)"
            """.write(to: backend, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: backend.path)

        let read = expectation(description: "the build is read")
        var build: String?
        HudBackgroundAgent.readBuild(of: backend, data: root.appendingPathComponent("data")) {
            build = $0
            read.fulfill()
        }
        wait(for: [read], timeout: 10)
        XCTAssertEqual(build, "9.8.7-0123456789ab-2026-10-27T16-00-00Z")
    }

    func testDevelopmentHasNoAgent() {
        var built = false
        let service: () -> BackgroundAgentService = {
            built = true
            return StandInService(status: .enabled, statusAfterRegister: .enabled)
        }
        let backend = URL(fileURLWithPath: "/nonexistent/codex-app-server")
        let data = URL(fileURLWithPath: "/nonexistent/data")

        XCTAssertNil(HudBackgroundAgent.make(for: .development, backend: backend, data: data, service: service))
        XCTAssertFalse(built)
        XCTAssertNotNil(HudBackgroundAgent.make(for: .agent, backend: backend, data: data, service: service))
        XCTAssertTrue(built)
    }

    func testTheStatusItemOffersLoginItemsOnlyWhileApprovalIsOutstanding() throws {
        var allowed = 0
        let statusItem = HudStatusItem(show: {}, allowInLoginItems: { allowed += 1 })
        let item = try XCTUnwrap(statusItem.menu.items.first { $0.title == "Allow JT in Login Items…" })
        XCTAssertTrue(item.isHidden)

        statusItem.offersLoginItems = true
        XCTAssertFalse(item.isHidden)
        let action = try XCTUnwrap(item.action)
        NSApplication.shared.sendAction(action, to: item.target, from: item)
        XCTAssertEqual(allowed, 1)

        statusItem.offersLoginItems = false
        XCTAssertTrue(item.isHidden)
    }
}

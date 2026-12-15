import Foundation
import ServiceManagement

/// What JT uses of macOS's service for the background agent it carries: `SMAppService` in
/// JT.app, a stand-in in tests.
protocol BackgroundAgentService: AnyObject {
    var status: SMAppService.Status { get }
    func register() throws
    func unregister() throws
}

extension SMAppService: BackgroundAgentService {}

/// JT.app's background agent, which runs the backend (`com.jtwingman.jt.backend`, carried in
/// `Contents/Library/LaunchAgents`). JT.app registers it on every launch and repairs a lost
/// registration; while macOS waits for the user to allow it, the status item offers Login
/// Items. Once attached, a backend of another build than the app's is restarted, so an updated
/// JT.app runs its own backend. Development runs never register it.
@MainActor
final class HudBackgroundAgent {
    nonisolated static let label = "com.jtwingman.jt.backend"
    nonisolated static let plistName = "\(label).plist"
    /// How often the status is checked while macOS waits for the user to allow the agent.
    static let approvalCheckInterval: TimeInterval = 3
    /// How long a restart may take: launchd stops the backend within the agent's `ExitTimeOut`
    /// (20 s), then starts it again.
    nonisolated static let restartTimeout: TimeInterval = 30

    enum State: Equatable {
        /// Not checked yet.
        case unknown
        /// Registered and allowed: macOS runs the backend.
        case running
        /// Registered, but macOS runs it only once the user allows JT in Login Items.
        case needsApproval
        /// Registering failed; macOS does not run the backend.
        case notRegistered
    }

    /// Runs `launchctl` with the arguments and reports its exit status on the main queue.
    typealias Launchctl = (_ arguments: [String], _ done: @escaping @MainActor (Int32) -> Void) -> Void
    /// Reports the build of the backend JT.app carries on the main queue, nil if unknown.
    typealias BundledBuild = (_ done: @escaping @MainActor (String?) -> Void) -> Void

    private let service: BackgroundAgentService
    private let launchctl: Launchctl
    private let openLoginItems: () -> Void
    private let bundledBuild: BundledBuild
    private(set) var state: State = .unknown
    /// Called on each change of state.
    var onChange: ((State) -> Void)?
    /// Called once the agent was restarted, so the page attaches to the new backend.
    var onRestarted: (() -> Void)?
    private var approvalTimer: Timer?
    /// The id of the page's `initialize` request on the current connection, until answered.
    private var initializeRequestID: NSObject?
    private var knownBundledBuild: String?
    /// One restart per launch: a backend still reporting another build afterwards is left
    /// running rather than restarted in a loop.
    private var restarted = false

    init(
        service: BackgroundAgentService,
        launchctl: @escaping Launchctl,
        openLoginItems: @escaping () -> Void,
        bundledBuild: @escaping BundledBuild
    ) {
        self.service = service
        self.launchctl = launchctl
        self.openLoginItems = openLoginItems
        self.bundledBuild = bundledBuild
    }

    /// JT.app's agent, or nil in development, where the shell stands in for it.
    static func make(
        for mode: BackendMode,
        backend: URL,
        data: URL,
        service: () -> BackgroundAgentService = { SMAppService.agent(plistName: plistName) }
    ) -> HudBackgroundAgent? {
        guard mode == .agent else { return nil }
        return HudBackgroundAgent(
            service: service(),
            launchctl: runLaunchctl,
            openLoginItems: { SMAppService.openSystemSettingsLoginItems() },
            bundledBuild: { done in readBuild(of: backend, data: data, done: done) })
    }

    var awaitsApproval: Bool { state == .needsApproval }

    /// Registers the agent. A registration macOS lost (`.notFound`, also after
    /// `sfltool resetbtm`) is unregistered first; registering one that never existed is
    /// unaffected by that. A failure is logged, not raised: the status says what happens next.
    func start() {
        if service.status == .notFound {
            do {
                try service.unregister()
            } catch {
                log("background agent: unregister failed: \(error.localizedDescription)")
            }
        }
        do {
            try service.register()
        } catch {
            log("background agent: register failed: \(error.localizedDescription)")
        }
        checkStatus()
    }

    /// Opens Login Items in System Settings, where the user allows JT.
    func allowInLoginItems() {
        openLoginItems()
        startApprovalChecks()
    }

    /// Reads the status again; while approval is outstanding, the timer calls this.
    func checkStatus() {
        let next: State
        switch service.status {
        case .enabled: next = .running
        case .requiresApproval: next = .needsApproval
        case .notRegistered, .notFound: next = .notRegistered
        @unknown default: next = .notRegistered
        }
        if next == .needsApproval {
            startApprovalChecks()
        } else {
            stopApprovalChecks()
        }
        guard next != state else { return }
        state = next
        if next == .notRegistered {
            log("background agent: not registered (status \(service.status.rawValue))")
        }
        onChange?(next)
    }

    func stop() {
        stopApprovalChecks()
    }

    /// A request the page sends on its connection; the answer to `initialize` names the
    /// backend's build.
    func pageSent(_ request: [String: Any]) {
        guard request["method"] as? String == "initialize", let id = request["id"] as? NSObject else { return }
        initializeRequestID = id
    }

    /// A line from the backend. The answer to the page's `initialize` names the backend's
    /// build; one other than the app's backend, or none (a backend from before builds were
    /// named, or a development build), has the agent restarted. While the app's own build is
    /// unknown, nothing is restarted.
    func backendSent(_ line: String) {
        guard let id = initializeRequestID, line.contains("\"userAgent\""),
              let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
              (message["id"] as? NSObject)?.isEqual(id) == true
        else { return }
        initializeRequestID = nil
        guard let result = message["result"] as? [String: Any], result["userAgent"] is String else { return }
        let running = result["buildId"] as? String
        withBundledBuild { [weak self] bundled in
            guard let self, let bundled, bundled != running else { return }
            self.restart(running: running ?? "no build", bundled: bundled)
        }
    }

    private func restart(running: String, bundled: String) {
        guard !restarted else {
            log("background agent: the backend is \(running), JT.app carries \(bundled); already restarted once")
            return
        }
        restarted = true
        log("background agent: the backend is \(running), JT.app carries \(bundled); restarting it")
        launchctl(["kickstart", "-k", "gui/\(getuid())/\(Self.label)"]) { [weak self] status in
            guard status == 0 else {
                log("background agent: restart failed (launchctl status \(status))")
                return
            }
            self?.onRestarted?()
        }
    }

    private func withBundledBuild(_ use: @escaping @MainActor (String?) -> Void) {
        if let knownBundledBuild { return use(knownBundledBuild) }
        bundledBuild { [weak self] build in
            self?.knownBundledBuild = build
            use(build)
        }
    }

    private func startApprovalChecks() {
        guard approvalTimer == nil else { return }
        approvalTimer = Timer.scheduledTimer(withTimeInterval: Self.approvalCheckInterval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.checkStatus() }
        }
    }

    private func stopApprovalChecks() {
        approvalTimer?.invalidate()
        approvalTimer = nil
    }

    /// The build in `codex-app-server --version`'s output, `codex-app-server <version> (<build>)`;
    /// nil for a development build, which prints only `codex-app-server <version>`.
    nonisolated static func build(versionOutput: String) -> String? {
        guard let last = versionOutput.split(whereSeparator: \.isWhitespace).last,
              last.count > 2, last.hasPrefix("("), last.hasSuffix(")")
        else { return nil }
        return String(last.dropFirst().dropLast())
    }

    /// Runs the backend JT.app carries with `--version`, on the data folder it uses.
    nonisolated static func readBuild(
        of backend: URL, data: URL, done: @escaping @MainActor (String?) -> Void
    ) {
        var environment = ProcessInfo.processInfo.environment
        environment["CODEX_HOME"] = data.path
        run(backend, ["--version"], environment: environment, timeout: 10) { status, output in
            done(status == 0 ? build(versionOutput: output) : nil)
        }
    }

    private nonisolated static func runLaunchctl(
        _ arguments: [String], _ done: @escaping @MainActor (Int32) -> Void
    ) {
        run(URL(fileURLWithPath: "/bin/launchctl"), arguments, environment: nil, timeout: restartTimeout) { status, _ in
            done(status)
        }
    }

    /// Runs a program off the main queue, ending it after `timeout`, and reports its exit status
    /// (-1 if it could not run or was ended) and standard output on the main queue.
    private nonisolated static func run(
        _ executable: URL,
        _ arguments: [String],
        environment: [String: String]?,
        timeout: TimeInterval,
        done: @escaping @MainActor (Int32, String) -> Void
    ) {
        DispatchQueue.global(qos: .utility).async {
            let process = Process()
            let output = Pipe()
            process.executableURL = executable
            process.arguments = arguments
            if let environment { process.environment = environment }
            process.standardInput = FileHandle.nullDevice
            process.standardOutput = output
            process.standardError = FileHandle.nullDevice
            let finished = DispatchSemaphore(value: 0)
            process.terminationHandler = { _ in finished.signal() }
            do {
                try process.run()
            } catch {
                DispatchQueue.main.async { MainActor.assumeIsolated { done(-1, "") } }
                return
            }
            // Both programs print a line at most, which the pipe holds until it is read.
            let ended = finished.wait(timeout: .now() + timeout) == .timedOut
            if ended {
                process.terminate()
                process.waitUntilExit()
            }
            let data = output.fileHandleForReading.readDataToEndOfFile()
            let status = !ended && process.terminationReason == .exit ? process.terminationStatus : -1
            let text = String(decoding: data, as: UTF8.self)
            DispatchQueue.main.async { MainActor.assumeIsolated { done(status, text) } }
        }
    }
}

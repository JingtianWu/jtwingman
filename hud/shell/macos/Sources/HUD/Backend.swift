import Foundation

/// Where the backend keeps JT's data, and where JT's tools work.
struct BackendFolders: Equatable {
    let data: URL
    let working: URL

    /// JT's data lives in `~/.jtwingman` unless a non-empty `JT_HOME` names another folder.
    /// JT works across the computer rather than in one project, so its tools start in the
    /// user's home folder.
    static func resolve(environment: [String: String], home: URL) -> BackendFolders {
        let data = environment["JT_HOME"].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0) }
        return BackendFolders(data: data ?? home.appendingPathComponent(".jtwingman"), working: home)
    }
}

/// Who runs the backend. The shell never runs it as its own child: the backend outlives the
/// HUD, and the shell attaches to it.
enum BackendMode: Equatable {
    /// JT.app: the background agent runs the backend; the shell only attaches.
    case agent
    /// Development: when no backend answers, the shell starts one detached, standing in for the
    /// agent, and never registers the agent.
    case development
}

/// The shell's connection to the backend running on the data folder's control socket, whose JSON-RPC
/// lines it passes on unparsed. JT.app showing its own page connects itself (`BackendConnection`),
/// so that the backend takes the user's acts from it. Otherwise, or when the backend does not take
/// that connection, as when JT.app was replaced while it ran, a relay process
/// (`codex-app-server attach`) carries the lines: everything goes on but the user's acts, which the
/// backend then refuses. Closing the connection leaves the backend running.
final class Backend {
    /// How long the shell waits for a backend to answer: a probe each `interval` until
    /// `deadline`.
    struct Pacing: Equatable {
        var interval: TimeInterval
        var deadline: TimeInterval

        static let standard = Pacing(interval: 0.3, deadline: 30)
    }

    /// The environment of a backend the shell starts: JT's own, the additions and its data
    /// folder. JT.app names itself to the backend on attaching, not here.
    static func environment(
        inherited: [String: String],
        added: [String: String],
        data: URL
    ) -> [String: String] {
        var environment = inherited.merging(added) { $1 }
        environment["CODEX_HOME"] = data.path
        return environment
    }

    enum AttachError: Error, LocalizedError, Equatable {
        case noAnswer(seconds: Int)

        var errorDescription: String? {
            switch self {
            case let .noAnswer(seconds): "no backend answered within \(seconds) s"
            }
        }
    }

    private let executable: URL
    private let folders: BackendFolders
    /// Added to the environment of a backend the shell starts, such as where the desktop driver
    /// listens.
    private let environment: [String: String]
    private let mode: BackendMode
    private let pacing: Pacing
    /// The page shown is JT's own, so the shell connects itself.
    private let actsForUser: Bool
    private var connection: BackendConnection?
    private var relay: Process?
    /// Relays told to stop and probes still running, kept until they have ended.
    private var closing: [Process] = []
    private var input: FileHandle?
    /// Lines the page sent before the relay was running.
    private var queued: [String] = []
    /// Each attach supersedes the one before; a stale probe's answer is ignored.
    private var generation = 0

    init(
        executable: URL,
        folders: BackendFolders,
        mode: BackendMode,
        environment: [String: String] = [:],
        pacing: Pacing = .standard,
        actsForUser: Bool = false
    ) {
        self.executable = executable
        self.folders = folders
        self.mode = mode
        self.environment = environment
        self.pacing = pacing
        self.actsForUser = actsForUser
    }

    /// Told to the page, which shows it, when only the relay is left to JT.app.
    static let actsForNobody = #"{"method":"warning","params":{"threadId":null,"message":"#
        + #""JT's backend does not recognize this JT, so nothing can be sent or approved here. Quit JT and open it again."}}"#

    /// The running relay's process, for checks.
    var relayProcessIdentifier: Int32? { relay?.processIdentifier }

    /// Opens a new connection, closing the one before: a backend that answers is attached to;
    /// otherwise in development one is started detached; then the shell waits for it, bounded.
    /// `onLine` and `completion` run on the main queue.
    func attach(onLine: @escaping (String) -> Void, completion: @escaping (Error?) -> Void) {
        stop()
        generation += 1
        let generation = generation
        let deadline = Date().addingTimeInterval(pacing.deadline)
        var started = false
        func attempt() {
            probe { [weak self] answers in
                guard let self, generation == self.generation else { return }
                if answers {
                    self.connect(onLine: onLine, completion: completion)
                    return
                }
                if self.mode == .development, !started {
                    started = true
                    do {
                        try self.startDetachedBackend()
                    } catch {
                        completion(error)
                        return
                    }
                }
                guard Date() < deadline else {
                    completion(AttachError.noAnswer(seconds: Int(self.pacing.deadline)))
                    return
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + self.pacing.interval) { attempt() }
            }
        }
        do {
            try FileManager.default.createDirectory(at: folders.data, withIntermediateDirectories: true)
        } catch {
            completion(error)
            return
        }
        attempt()
    }

    /// Opens the connection to the backend that answered: the shell's own where the page is JT's,
    /// else a relay's.
    private func connect(onLine: @escaping (String) -> Void, completion: @escaping (Error?) -> Void) {
        let generation = generation
        let relay = { [weak self] in
            guard let self, generation == self.generation else { return }
            do {
                try self.startRelay(onLine: onLine)
                completion(nil)
            } catch {
                completion(error)
            }
        }
        guard actsForUser else { return relay() }
        let socket = BackendConnection.socket(data: folders.data)
        DispatchQueue.global(qos: .userInitiated).async {
            let opened = Result { try BackendConnection(to: socket) }
            DispatchQueue.main.async { [weak self] in
                switch opened {
                case let .failure(error):
                    FileHandle.standardError.write(Data("HUD: \(error.localizedDescription)\n".utf8))
                    relay()
                    if let self, generation == self.generation { onLine(Self.actsForNobody) }
                case let .success(connection):
                    guard let self, generation == self.generation else { return connection.close() }
                    self.connection = connection
                    connection.start(onLine: { [weak self] line in
                        guard let self, generation == self.generation else { return }
                        onLine(line)
                    }, onEnd: { [weak self] in
                        // What the page sends now waits for the next attach.
                        guard let self, generation == self.generation else { return }
                        self.connection = nil
                        FileHandle.standardError.write(Data("HUD: the connection to the backend ended\n".utf8))
                    })
                    self.sendQueued()
                    completion(nil)
                }
            }
        }
    }

    private func sendQueued() {
        let queued = queued
        self.queued = []
        for line in queued { send(line) }
    }

    func send(_ line: String) {
        if let connection { return connection.send(line) }
        guard let input else {
            queued.append(line)
            return
        }
        try? input.write(contentsOf: Data((line + "\n").utf8))
    }

    /// Closes the connection: the relay ends with its input. The backend keeps running.
    func stop() {
        generation += 1
        queued = []
        try? input?.close()
        input = nil
        connection?.close()
        connection = nil
        if let relay { closing.append(relay) }
        relay = nil
    }

    /// The relay's own environment: the data folder, so it finds the same socket.
    private var relayEnvironment: [String: String] {
        var environment = ProcessInfo.processInfo.environment
        environment["CODEX_HOME"] = folders.data.path
        return environment
    }

    /// Whether a backend answers: a relay with no input connects and leaves at once.
    private func probe(_ answered: @escaping (Bool) -> Void) {
        let process = Process()
        process.executableURL = executable
        process.arguments = ["attach"]
        process.environment = relayEnvironment
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { [weak self] process in
            let answers = process.terminationReason == .exit && process.terminationStatus == 0
            DispatchQueue.main.async {
                self?.closing.removeAll { $0 === process }
                answered(answers)
            }
        }
        do {
            try process.run()
            closing.append(process)
        } catch {
            DispatchQueue.main.async { answered(false) }
        }
    }

    private func startRelay(onLine: @escaping (String) -> Void) throws {
        let process = Process()
        let toBackend = Pipe()
        let fromBackend = Pipe()
        process.executableURL = executable
        process.arguments = ["attach"]
        process.environment = relayEnvironment
        process.standardInput = toBackend
        process.standardOutput = fromBackend
        process.standardError = FileHandle.standardError

        // Lines of a connection already replaced are answers to an earlier page; they are dropped.
        let generation = generation
        var buffer = Data()
        fromBackend.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
                return
            }
            buffer.append(data)
            while let newline = buffer.firstIndex(of: 0x0A) {
                let line = String(decoding: buffer[..<newline], as: UTF8.self)
                buffer.removeSubrange(...newline)
                DispatchQueue.main.async {
                    guard let self, generation == self.generation else { return }
                    onLine(line)
                }
            }
        }
        process.terminationHandler = { [weak self] process in
            DispatchQueue.main.async {
                guard let self else { return }
                self.closing.removeAll { $0 === process }
                guard generation == self.generation else { return }
                // The backend went or broke the connection; what the page sends now waits for
                // the next attach instead of reaching a closed pipe.
                self.input = nil
                self.relay = nil
                FileHandle.standardError.write(Data(
                    "HUD: the connection to the backend ended (status \(process.terminationStatus))\n".utf8))
            }
        }

        try process.run()
        let input = toBackend.fileHandleForWriting
        // A relay that has ended answers a write with an error, not a signal that ends JT.
        _ = fcntl(input.fileDescriptor, F_SETNOSIGPIPE, 1)
        relay = process
        self.input = input
        sendQueued()
    }

    /// Starts the backend on the control socket in a session of its own, so it outlives the
    /// shell, its terminal and its signals, as the agent's backend does. It inherits only the
    /// shell's standard error.
    private func startDetachedBackend() throws {
        let environment = Self.environment(
            inherited: ProcessInfo.processInfo.environment,
            added: self.environment,
            data: folders.data)
        let arguments = [executable.path, "--listen", "unix://"]

        var attributes: posix_spawnattr_t?
        posix_spawnattr_init(&attributes)
        defer { posix_spawnattr_destroy(&attributes) }
        posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_SETSID | POSIX_SPAWN_CLOEXEC_DEFAULT))
        var actions: posix_spawn_file_actions_t?
        posix_spawn_file_actions_init(&actions)
        defer { posix_spawn_file_actions_destroy(&actions) }
        posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0)
        posix_spawn_file_actions_adddup2(&actions, STDERR_FILENO, STDOUT_FILENO)
        posix_spawn_file_actions_addinherit_np(&actions, STDERR_FILENO)
        posix_spawn_file_actions_addchdir_np(&actions, folders.working.path)

        let argv = arguments.map { strdup($0) } + [nil]
        let envp = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            argv.forEach { free($0) }
            envp.forEach { free($0) }
        }
        var pid: pid_t = 0
        let status = posix_spawn(&pid, executable.path, &actions, &attributes, argv, envp)
        guard status == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(status), userInfo: [
                NSLocalizedDescriptionKey: "could not start the backend: \(String(cString: strerror(status)))",
            ])
        }
        // Reaped if it ends while the shell runs; it is never stopped from here.
        let exit = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .global())
        exit.setEventHandler {
            var status: Int32 = 0
            waitpid(pid, &status, 0)
            exit.cancel()
        }
        exit.resume()
    }
}

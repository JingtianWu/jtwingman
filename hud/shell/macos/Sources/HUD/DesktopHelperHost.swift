import Foundation

/// The desktop helper (`jt-desktop`), run for as long as JT is, as the desktop driver is: JT.app's
/// own child, so macOS counts its work in the user's apps, on the screen and in Reminders and Notes
/// as JT's, and names JT in any permission it asks for. macOS holds the backend, its own background
/// agent, responsible for what that starts, and would ask by the backend's file name. The backend
/// learns the helper's socket on attaching.
final class DesktopHelperHost: @unchecked Sendable {
    /// Names the helper to run instead of the carried one, as in development.
    static let helperVariable = "JT_DESKTOP_HELPER"
    /// How long after the helper stopped by itself it is started again.
    static let restartDelay: TimeInterval = 1

    let socket: String
    private let executable: URL
    private let restartDelay: TimeInterval
    private let lock = NSLock()
    private var process: Process?
    /// The helper ends when JT does, with the pipe JT holds open.
    private var liveness: FileHandle?
    private var stopped = false

    /// The helper: the one `JT_DESKTOP_HELPER` names, else the one carried beside the backend.
    static func helper(environment: [String: String], backend: URL) -> URL {
        environment[helperVariable].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0) }
            ?? backend.deletingLastPathComponent().appendingPathComponent("jt-desktop")
    }

    /// The helper's socket, in a folder of its own inside JT's data folder.
    static func socket(data: URL) -> URL {
        data.appendingPathComponent("desktop", isDirectory: true).appendingPathComponent("helper.sock")
    }

    /// Starts the helper; nil when JT has none, its socket's path is too long or it cannot start.
    static func start(
        executable: URL, socket: URL, restartDelay: TimeInterval = restartDelay
    ) -> DesktopHelperHost? {
        guard FileManager.default.isExecutableFile(atPath: executable.path),
              socket.path.utf8.count <= CuaDriverLaunch.socketPathLimit
        else { return nil }
        let host = DesktopHelperHost(
            executable: executable, socket: socket.path, restartDelay: restartDelay)
        do {
            try host.run()
            return host
        } catch {
            NSLog("JT: the desktop helper could not start: %@", error.localizedDescription)
            return nil
        }
    }

    private init(executable: URL, socket: String, restartDelay: TimeInterval) {
        self.executable = executable
        self.socket = socket
        self.restartDelay = restartDelay
    }

    private func run() throws {
        try lock.withLock {
            guard !stopped else { return }
            let files = FileManager.default
            let folder = URL(fileURLWithPath: socket).deletingLastPathComponent().path
            try files.createDirectory(
                atPath: folder, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
            try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder)
            if files.fileExists(atPath: socket) { try files.removeItem(atPath: socket) }
            let process = Process()
            let liveness = Pipe()
            process.executableURL = executable
            process.arguments = ["serve", socket]
            process.standardInput = liveness
            process.standardOutput = FileHandle.standardError
            process.standardError = FileHandle.standardError
            process.terminationHandler = { [weak self] process in self?.ended(process) }
            try process.run()
            self.process = process
            self.liveness = liveness.fileHandleForWriting
        }
    }

    private func ended(_ process: Process) {
        guard !lock.withLock({ stopped }) else { return }
        NSLog("JT: the desktop helper stopped (status %d); starting it again", process.terminationStatus)
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + restartDelay) { [weak self] in
            do {
                try self?.run()
            } catch {
                NSLog("JT: the desktop helper could not start: %@", error.localizedDescription)
            }
        }
    }

    func stop() {
        lock.withLock {
            stopped = true
            try? liveness?.close()
            if let process, process.isRunning { process.terminate() }
        }
    }
}

import Foundation

/// How JT runs the desktop driver's daemon (cua-driver): as JT's own child, so macOS attributes
/// its Accessibility and Screen Recording use to JT, on a private socket the backend's
/// `computer_use` tasks reach. JT's worker, not the driver, decides what a task may do, so the
/// driver runs without its own permission window, scripts, update check or telemetry. In its
/// `standard` mode it asks nothing about the tools a task gets, and refuses input to macOS's
/// security and permission prompts, which are the user's to answer.
struct CuaDriverLaunch: Equatable {
    /// Names the driver to run instead of the carried one, as in development.
    static let driverVariable = "JT_CUA_DRIVER"
    /// This JT.app's bundle id.
    static var hostBundleID: String { Bundle.main.bundleIdentifier ?? "com.jtwingman.jt" }
    /// JT's cursor, which the driver shows where a task acts: the theme's id, and the name of
    /// its file. Drawn by `Resources/cursor-themes/build_jt_cursor.py`.
    static let cursorTheme = "com.jtwingman.cursor"
    /// How long a move takes, whatever its length, and how long a resting cursor stays, in
    /// milliseconds: the times of JT's own cursor, `SoftwareCursorOverlay`.
    static let cursorMove = 550, cursorRest = 30_000
    /// A Unix socket's path must fit in `sockaddr_un`.
    static let socketPathLimit = 103

    let executable: URL
    let arguments: [String]
    let environment: [String: String]
    let socket: String

    /// The driver: the one `JT_CUA_DRIVER` names, else the one carried beside the backend.
    static func driver(environment: [String: String], backend: URL) -> URL {
        environment[driverVariable].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0) }
            ?? backend.deletingLastPathComponent().appendingPathComponent("cua-driver")
    }

    /// The daemon's socket, in a folder of its own inside JT's data folder; nil when the path is
    /// too long for a socket.
    static func socket(data: URL) -> URL? {
        let socket = data.appendingPathComponent("cua", isDirectory: true)
            .appendingPathComponent("driver.sock")
        return socket.path.utf8.count <= socketPathLimit ? socket : nil
    }

    /// The folder of the cursor themes the app carries in its `Resources`; nil without JT's, so
    /// the driver shows its own cursor.
    static func cursorThemes(app: URL?) -> URL? {
        guard let themes = app?.appendingPathComponent("cursor-themes", isDirectory: true),
            FileManager.default.fileExists(
                atPath: themes.appendingPathComponent("\(cursorTheme).cua-theme").path)
        else { return nil }
        return themes
    }

    /// `cursorThemes` is the folder the driver finds JT's cursor in, read in place: nothing is
    /// installed into the user's own driver settings.
    static func make(
        executable: URL,
        cursorThemes: URL?,
        socket: String,
        hostBundleID: String,
        hostPID: Int32,
        inherited: [String: String]
    ) -> CuaDriverLaunch {
        var environment = inherited.filter { key, _ in
            !key.hasPrefix("CUA_DRIVER_") && key != "CUA_TELEMETRY_ENABLED"
        }
        environment["CUA_DRIVER_EMBEDDED"] = "1"
        environment["CUA_DRIVER_HOST_BUNDLE_ID"] = hostBundleID
        environment["CUA_DRIVER_EMBEDDED_HOST_PID"] = String(hostPID)
        environment["CUA_DRIVER_PERMISSION_MODE"] = "standard"
        environment["CUA_DRIVER_DISABLE_RUN_SCRIPT"] = "1"
        environment["CUA_DRIVER_RS_UPDATE_CHECK"] = "false"
        environment["CUA_DRIVER_RS_TELEMETRY_ENABLED"] = "false"
        var cursor = ["--glide-ms", String(cursorMove), "--idle-hide-ms", String(cursorRest)]
        if let cursorThemes {
            environment["CUA_DRIVER_CURSOR_THEME_DIR"] = cursorThemes.path
            cursor += ["--cursor-theme", cursorTheme]
        }
        return CuaDriverLaunch(
            executable: executable,
            arguments: [
                "serve",
                "--embedded",
                // The daemon ends when JT does, with the pipe JT holds open.
                "--parent-liveness-stdio",
                // The HUD asks for the grants (H8); the driver shows no window of its own.
                "--no-permissions-gate",
                "--socket", socket,
                "--host-bundle-id", hostBundleID,
                "--permission-mode", "standard",
            ] + cursor,
            environment: environment,
            socket: socket)
    }

    /// What JT.app tells the backend on attaching (`desktop/driver/attach`): which app and process
    /// are JT, so no `computer_use` task can target it and a look leaves its windows out, and
    /// where its driver's daemon and its desktop helper listen when it runs them.
    static func attachParams(
        socket: String?, helperSocket: String?, hostBundleID: String, hostPID: Int32
    ) -> [String: Any] {
        var params: [String: Any] = ["bundleId": hostBundleID, "pid": Int(hostPID)]
        if let socket { params["socket"] = socket }
        if let helperSocket { params["helperSocket"] = helperSocket }
        return params
    }
}

/// The running daemon, for as long as JT runs.
final class CuaDriverHost {
    private let process: Process
    private let liveness: FileHandle
    /// Where the daemon listens, which the backend learns on attaching.
    let socket: String

    /// Starts the daemon when JT carries a driver; nil when it does not or the daemon cannot start.
    static func start(launch: CuaDriverLaunch) -> CuaDriverHost? {
        guard FileManager.default.isExecutableFile(atPath: launch.executable.path) else {
            return nil
        }
        let folder = URL(fileURLWithPath: launch.socket).deletingLastPathComponent()
        do {
            try FileManager.default.createDirectory(
                at: folder, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
            if FileManager.default.fileExists(atPath: launch.socket) {
                try FileManager.default.removeItem(atPath: launch.socket)
            }
            let process = Process()
            let liveness = Pipe()
            process.executableURL = launch.executable
            process.arguments = launch.arguments
            process.environment = launch.environment
            process.standardInput = liveness
            process.standardOutput = FileHandle.standardError
            process.standardError = FileHandle.standardError
            process.terminationHandler = { process in
                NSLog("JT: the desktop driver stopped (status %d)", process.terminationStatus)
            }
            try process.run()
            return CuaDriverHost(
                process: process,
                liveness: liveness.fileHandleForWriting,
                socket: launch.socket)
        } catch {
            NSLog("JT: the desktop driver could not start: %@", error.localizedDescription)
            return nil
        }
    }

    private init(process: Process, liveness: FileHandle, socket: String) {
        self.process = process
        self.liveness = liveness
        self.socket = socket
    }

    func stop() {
        try? liveness.close()
        if process.isRunning {
            process.terminate()
        }
    }
}

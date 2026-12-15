import Foundation

/// Opened from Finder, JT has no terminal and its standard error is discarded. The shell's and the
/// backend's messages then go to `~/Library/Logs/JT/JT.log`; a log over 5 MB at launch moves to
/// `JT.log.1`, keeping up to five earlier logs.
enum HudLogFile {
    private static let fileName = "JT.log"
    private static let maxBytes: Int64 = 5 * 1024 * 1024
    private static let maxBackups = 5

    static func logDirectoryURL() -> URL {
        let library = FileManager().urls(for: .libraryDirectory, in: .userDomainMask).first
            ?? FileManager().homeDirectoryForCurrentUser.appendingPathComponent("Library", isDirectory: true)
        return library
            .appendingPathComponent("Logs", isDirectory: true)
            .appendingPathComponent("JT", isDirectory: true)
    }

    static func logFileURL() -> URL {
        logDirectoryURL().appendingPathComponent(fileName, isDirectory: false)
    }

    /// Points standard input, output and error at `/dev/null` where one is a socket, before anything
    /// is written. Whoever starts JT could otherwise hand it a connection to the backend and have
    /// JT's own log line vouch for what they sent on it.
    static func refuseInheritedSockets() {
        for descriptor in [STDIN_FILENO, STDOUT_FILENO, STDERR_FILENO] {
            var current = stat()
            guard fstat(descriptor, &current) == 0, current.st_mode & S_IFMT == S_IFSOCK else { continue }
            let null = open("/dev/null", O_RDWR)
            guard null >= 0, dup2(null, descriptor) >= 0 else { exit(EXIT_FAILURE) }
            if null != descriptor { close(null) }
        }
    }

    /// Points standard error at the log when it is discarded; the backend inherits it. A terminal
    /// or a file chosen by whoever started JT keeps it.
    static func captureDiscardedStandardError() {
        guard standardErrorIsDiscarded() else { return }
        do {
            try FileManager().createDirectory(at: logDirectoryURL(), withIntermediateDirectories: true)
            try rotateIfNeeded(directory: logDirectoryURL())
        } catch {
            // Best-effort only: never block launch on logging.
            return
        }
        let descriptor = open(logFileURL().path, O_WRONLY | O_CREAT | O_APPEND, 0o644)
        guard descriptor >= 0 else { return }
        dup2(descriptor, STDERR_FILENO)
        close(descriptor)
        let started = ISO8601DateFormatter().string(from: Date())
        FileHandle.standardError.write(Data("HUD: started \(started), pid \(getpid())\n".utf8))
    }

    private static func standardErrorIsDiscarded() -> Bool {
        var current = stat()
        var null = stat()
        guard fstat(STDERR_FILENO, &current) == 0, stat("/dev/null", &null) == 0 else { return false }
        return current.st_dev == null.st_dev && current.st_ino == null.st_ino
    }

    static func rotateIfNeeded(directory: URL) throws {
        let url = directory.appendingPathComponent(fileName, isDirectory: false)
        guard let attrs = try? FileManager().attributesOfItem(atPath: url.path),
              let size = attrs[.size] as? NSNumber
        else { return }

        if size.int64Value < maxBytes { return }

        let fm = FileManager()

        let oldest = rotatedURL(index: maxBackups, in: directory)
        if fm.fileExists(atPath: oldest.path) {
            try fm.removeItem(at: oldest)
        }

        if maxBackups > 1 {
            for idx in stride(from: maxBackups - 1, through: 1, by: -1) {
                let src = rotatedURL(index: idx, in: directory)
                let dst = rotatedURL(index: idx + 1, in: directory)
                if fm.fileExists(atPath: src.path) {
                    if fm.fileExists(atPath: dst.path) {
                        try fm.removeItem(at: dst)
                    }
                    try fm.moveItem(at: src, to: dst)
                }
            }
        }

        let first = rotatedURL(index: 1, in: directory)
        if fm.fileExists(atPath: first.path) {
            try fm.removeItem(at: first)
        }
        if fm.fileExists(atPath: url.path) {
            try fm.moveItem(at: url, to: first)
        }
    }

    private static func rotatedURL(index: Int, in directory: URL) -> URL {
        directory.appendingPathComponent("\(fileName).\(index)", isDirectory: false)
    }
}

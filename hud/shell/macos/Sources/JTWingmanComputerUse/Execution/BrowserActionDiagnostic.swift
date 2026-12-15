import Foundation

/// Opt-in diagnostic events; no page text, URLs, screenshots or credentials.
package enum BrowserActionDiagnostic {
    private static let lock = NSLock()
    private static let outputPath: String? = {
        let environment = ProcessInfo.processInfo.environment
        if let explicit = environment["JTWINGMAN_BROWSER_DIAGNOSTIC_LOG"], !explicit.isEmpty {
            return explicit
        }
        guard let root = environment["JTWINGMAN_REALTIME_TRACE_ROOT"], !root.isEmpty else { return nil }
        return URL(fileURLWithPath: root, isDirectory: true)
            .appendingPathComponent("browser-diagnostics", isDirectory: true)
            .appendingPathComponent("process-\(ProcessInfo.processInfo.processIdentifier).jsonl").path
    }()
    package static func record(_ event: String, _ fields: [String: String] = [:]) {
        guard let path = outputPath else { return }
        var row = fields
        row["event"] = event
        row["uptime"] = String(ProcessInfo.processInfo.systemUptime)
        row["unix_time"] = String(Date().timeIntervalSince1970)
        row["main_thread"] = String(Thread.isMainThread)
        row["emitter_pid"] = String(ProcessInfo.processInfo.processIdentifier)
        guard let data = try? JSONSerialization.data(withJSONObject: row, options: .sortedKeys) else { return }
        lock.withLock {
            try? FileManager.default.createDirectory(
                at: URL(fileURLWithPath: path).deletingLastPathComponent(),
                withIntermediateDirectories: true)
            if !FileManager.default.fileExists(atPath: path) { _ = FileManager.default.createFile(atPath: path, contents: nil) }
            guard let handle = FileHandle(forWritingAtPath: path) else { return }
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data + Data([10]))
        }
    }
}

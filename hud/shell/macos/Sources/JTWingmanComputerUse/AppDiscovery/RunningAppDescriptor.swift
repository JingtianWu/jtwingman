import AppKit
import Darwin

public struct RunningAppDescriptor: @unchecked Sendable {
    public let name: String
    public let bundleIdentifier: String?
    public let pid: pid_t
    public let runningApplication: NSRunningApplication

    public init(
        name: String,
        bundleIdentifier: String?,
        pid: pid_t,
        runningApplication: NSRunningApplication
    ) {
        self.name = name
        self.bundleIdentifier = bundleIdentifier
        self.pid = pid
        self.runningApplication = runningApplication
    }
}

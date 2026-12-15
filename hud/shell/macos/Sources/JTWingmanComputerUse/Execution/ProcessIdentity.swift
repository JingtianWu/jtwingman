import Darwin

/// Kernel process incarnation, independent of AppKit application metadata.
public struct ProcessIdentity: Equatable, Sendable {
    public let pid: pid_t
    public let seconds: UInt64
    public let microseconds: UInt64
    public static func capture(_ pid: pid_t) throws -> ProcessIdentity {
        guard pid > 0 else { throw ComputerUseError.appNotFound("process \(pid)") }
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        errno = 0
        let count = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size)
        let code = errno
        guard count == size else {
            if count <= 0 && code == ESRCH { throw ComputerUseError.appNotFound("process \(pid)") }
            throw ComputerUseError.stateUnavailable("Process identity could not be read (errno \(code)).")
        }
        return ProcessIdentity(pid: pid, seconds: info.pbi_start_tvsec, microseconds: info.pbi_start_tvusec)
    }
    public func validate() throws {
        guard try Self.capture(pid) == self else { throw ComputerUseError.appNotFound("replaced process \(pid)") }
    }
}

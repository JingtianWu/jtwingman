import Foundation
import Security

/// The desktop tools served on a Unix socket. JT.app starts the helper this way, as its own child,
/// so macOS counts what the helper does as JT's own and asks for any permission as JT; the backend,
/// which macOS runs apart from JT.app, connects here. Each connection has a server of its own, and
/// what it asked for stops when it closes.
public final class DesktopSocketServer: Sendable {
    public enum Failure: Error, Equatable {
        case pathTooLong
        case refused(String)
    }

    private let listener: Int32
    private let admits: @Sendable (Int32) -> Bool
    private let makeServer: @Sendable () -> DesktopServer

    /// Listens on `path`, for this user alone.
    public init(
        path: String,
        admits: @escaping @Sendable (Int32) -> Bool = DesktopPeer.isBackend,
        makeServer: @escaping @Sendable () -> DesktopServer = {
            DesktopServer(askForAccessibility: AccessibilityRequest.ask)
        }
    ) throws {
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: address.sun_path) else {
            throw Failure.pathTooLong
        }
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: bytes) }
        let listener = socket(AF_UNIX, SOCK_STREAM, 0)
        guard listener >= 0 else { throw Failure.refused(String(cString: strerror(errno))) }
        _ = fcntl(listener, F_SETFD, FD_CLOEXEC)
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, chmod(path, 0o600) == 0, listen(listener, 16) == 0 else {
            let reason = String(cString: strerror(errno))
            close(listener)
            throw Failure.refused(reason)
        }
        self.listener = listener
        self.admits = admits
        self.makeServer = makeServer
    }

    /// Serves each connection the backend makes, until the helper ends.
    public func start() {
        let thread = Thread { [self] in
            while true {
                let connection = accept(listener, nil, nil)
                guard connection >= 0 else {
                    if errno == EINTR || errno == ECONNABORTED { continue }
                    return
                }
                _ = fcntl(connection, F_SETFD, FD_CLOEXEC)
                var on: Int32 = 1
                setsockopt(
                    connection, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
                guard admits(connection) else {
                    close(connection)
                    continue
                }
                let server = makeServer()
                Task.detached {
                    let handle = FileHandle(fileDescriptor: connection, closeOnDealloc: true)
                    await server.serve(
                        lines: Self.lines(of: connection), output: handle, whenInputEnds: .cancel)
                    try? handle.close()
                }
            }
        }
        thread.name = "jt-desktop connections"
        thread.start()
    }

    /// The lines read from `connection`, on a thread of its own: `FileHandle`'s own lines share one
    /// reader, so a quiet connection would hold up the others.
    private static func lines(of connection: Int32) -> AsyncStream<String> {
        AsyncStream { lines in
            let thread = Thread {
                var received = Data()
                var buffer = [UInt8](repeating: 0, count: 65536)
                while true {
                    let count = read(connection, &buffer, buffer.count)
                    if count < 0, errno == EINTR { continue }
                    guard count > 0 else { break }
                    received.append(contentsOf: buffer[..<count])
                    while let end = received.firstIndex(of: 0x0A) {
                        lines.yield(String(decoding: received[..<end], as: UTF8.self))
                        received = Data(received[received.index(after: end)...])
                    }
                }
                lines.finish()
            }
            thread.name = "jt-desktop requests"
            thread.start()
        }
    }
}

/// Who may use the helper on its socket. It acts with JT's permissions, so in a signed JT only the
/// backend signed by the same team may, not another program of the user's, such as one a task runs.
/// The kernel says who connected. A helper no team signed, as in development, serves any process of
/// its user.
public enum DesktopPeer {
    /// The backend's signing identifier.
    static let backendIdentifier = "codex-app-server"
    private static let peerToken: Int32 = 0x006  // LOCAL_PEERTOKEN

    /// What the backend's signature must meet when `team` signed this helper.
    static func requirement(team: String) -> String {
        "anchor apple generic and identifier \"\(backendIdentifier)\" "
            + "and certificate leaf[subject.OU] = \"\(team)\""
    }

    /// Whether the process on the other end of the connected socket is the backend.
    @Sendable public static func isBackend(_ connection: Int32) -> Bool {
        guard let team = ownTeam else { return true }
        return peer(of: connection, meets: requirement(team: team))
    }

    /// Whether the running code on the other end of the connected socket meets `requirement`.
    static func peer(of connection: Int32, meets requirement: String) -> Bool {
        var token = [UInt8](repeating: 0, count: 32)
        var length = socklen_t(token.count)
        guard getsockopt(connection, 0 /* SOL_LOCAL */, peerToken, &token, &length) == 0,
              Int(length) == token.count
        else { return false }
        var code: SecCode?
        let attributes = [kSecGuestAttributeAudit: Data(token)] as CFDictionary
        var rule: SecRequirement?
        guard SecCodeCopyGuestWithAttributes(nil, attributes, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(requirement as CFString, [], &rule)
                == errSecSuccess, let rule
        else { return false }
        return SecCodeCheckValidity(code, [], rule) == errSecSuccess
    }

    /// The team that signed this helper; nil when none did.
    private static let ownTeam: String? = {
        var code: SecCode?
        var file: SecStaticCode?
        var information: CFDictionary?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              SecCodeCopyStaticCode(code, [], &file) == errSecSuccess, let file,
              SecCodeCopySigningInformation(
                  file, SecCSFlags(rawValue: kSecCSSigningInformation), &information) == errSecSuccess
        else { return nil }
        let team = (information as? [CFString: Any])?[kSecCodeInfoTeamIdentifier] as? String
        return team.flatMap { $0.isEmpty ? nil : $0 }
    }()
}

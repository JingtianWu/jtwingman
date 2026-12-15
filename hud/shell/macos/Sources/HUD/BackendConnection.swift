import Foundation

/// This process's own connection to the backend on its control socket, over which JT.app sends what
/// the page and the shell ask. The backend asks the kernel who connected and takes the user's acts,
/// such as an approval, from JT.app alone; the relay (`codex-app-server attach`) carries everything
/// else for any process that runs it. One WebSocket text message is one JSON-RPC line.
final class BackendConnection: @unchecked Sendable {
    enum Failure: Error, LocalizedError, Equatable {
        case refused(String)

        var errorDescription: String? {
            switch self {
            case let .refused(reason): "the backend did not take JT's own connection: \(reason)"
            }
        }
    }

    /// The control socket of the backend whose data folder is `data`.
    static func socket(data: URL) -> URL {
        data.appendingPathComponent("app-server-control/app-server-control.sock")
    }

    private let descriptor: Int32
    private let writes = DispatchQueue(label: "com.jtwingman.jt.backend-writes")
    /// What was read and not yet taken as a message; only the opener, then the reader, touches it.
    private var received = Data()

    /// Connects and agrees on the WebSocket. Blocks while the backend checks who connected, so it is
    /// called off the main thread; `timeout` is in seconds.
    init(to socket: URL, timeout: Int = 10) throws {
        let descriptor = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard descriptor >= 0 else { throw Failure.refused("no socket") }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let path = Array(socket.path.utf8)
        guard path.count < MemoryLayout.size(ofValue: address.sun_path) else {
            Darwin.close(descriptor)
            throw Failure.refused("its socket's path is too long")
        }
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: path) }
        var on: Int32 = 1
        setsockopt(descriptor, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(descriptor, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else {
            let reason = String(cString: strerror(errno))
            Darwin.close(descriptor)
            throw Failure.refused(reason)
        }
        self.descriptor = descriptor
        // Only agreeing on the connection is hurried; afterwards a quiet backend is just quiet.
        setTimeout(timeout)
        try upgrade()
        setTimeout(0)
    }

    deinit { Darwin.close(descriptor) }

    /// Passes each line the backend sends to `onLine`, then calls `onEnd` once the connection is
    /// over, both on the main queue.
    func start(onLine: @escaping (String) -> Void, onEnd: @escaping () -> Void) {
        let thread = Thread { [self] in
            while let message = try? nextMessage() {
                let line = String(decoding: message, as: UTF8.self)
                DispatchQueue.main.async { onLine(line) }
            }
            DispatchQueue.main.async { onEnd() }
        }
        thread.name = "JT backend"
        thread.start()
    }

    /// Sends one line. The lines go out in the order they were given.
    func send(_ line: String) {
        writes.async { [self] in try? write(frame(0x1, Data(line.utf8))) }
    }

    /// Ends the connection, after what was already sent; the backend keeps running.
    func close() {
        writes.async { [self] in
            try? write(frame(0x8, Data()))
            shutdown(descriptor, SHUT_RDWR)
        }
    }

    private func setTimeout(_ seconds: Int) {
        var limit = timeval(tv_sec: seconds, tv_usec: 0)
        for option in [SO_RCVTIMEO, SO_SNDTIMEO] {
            setsockopt(descriptor, SOL_SOCKET, option, &limit, socklen_t(MemoryLayout<timeval>.size))
        }
    }

    private func upgrade() throws {
        let key = Data((0..<16).map { _ in UInt8.random(in: .min ... .max) }).base64EncodedString()
        let request = [
            "GET / HTTP/1.1", "Host: localhost", "Upgrade: websocket", "Connection: Upgrade",
            "Sec-WebSocket-Key: \(key)", "Sec-WebSocket-Version: 13", "", "",
        ].joined(separator: "\r\n")
        try write(Data(request.utf8))
        let end = Data("\r\n\r\n".utf8)
        while received.range(of: end) == nil { try read() }
        let head = received.range(of: end)!
        guard String(decoding: received[..<head.lowerBound], as: UTF8.self).hasPrefix("HTTP/1.1 101") else {
            throw Failure.refused("it answered something else")
        }
        received = Data(received[head.upperBound...])
    }

    /// One final frame of `kind`, masked as a client's must be.
    private func frame(_ kind: UInt8, _ payload: Data) -> Data {
        var frame = Data([0x80 | kind])
        switch payload.count {
        case ..<126: frame.append(0x80 | UInt8(payload.count))
        case ..<65536:
            frame.append(0x80 | 126)
            frame.append(contentsOf: [UInt8(payload.count >> 8), UInt8(payload.count & 0xFF)])
        default:
            frame.append(0x80 | 127)
            frame.append(contentsOf: (0..<8).reversed().map { UInt8((payload.count >> ($0 * 8)) & 0xFF) })
        }
        let mask = (0..<4).map { _ in UInt8.random(in: .min ... .max) }
        frame.append(contentsOf: mask)
        var masked = [UInt8](payload)
        for index in masked.indices { masked[index] ^= mask[index & 3] }
        frame.append(contentsOf: masked)
        return frame
    }

    /// The next whole text message, its fragments joined.
    private func nextMessage() throws -> Data {
        var whole = Data()
        while true {
            let head = try take(2)
            let final = head[0] & 0x80 != 0
            var length = Int(head[1] & 0x7F)
            if length == 126 { length = try take(2).reduce(0) { $0 << 8 | Int($1) } }
            else if length == 127 { length = try take(8).reduce(0) { $0 << 8 | Int($1) } }
            let payload = try take(length)
            switch head[0] & 0x0F {
            case 0x0, 0x1:
                whole.append(payload)
                if final { return whole }
            case 0x8: throw Failure.refused("it closed the connection")
            case 0x9: writes.async { [self] in try? write(frame(0xA, payload)) }
            default: break
            }
        }
    }

    private func take(_ count: Int) throws -> Data {
        while received.count < count { try read() }
        let taken = Data(received.prefix(count))
        received = Data(received.dropFirst(count))
        return taken
    }

    private func read() throws {
        var buffer = [UInt8](repeating: 0, count: 65536)
        let count = Darwin.read(descriptor, &buffer, buffer.count)
        guard count > 0 else { throw Failure.refused(count == 0 ? "it closed the connection" : "it took too long") }
        received.append(contentsOf: buffer[..<count])
    }

    private func write(_ data: Data) throws {
        var sent = 0
        try data.withUnsafeBytes { bytes in
            while sent < bytes.count {
                let count = Darwin.write(descriptor, bytes.baseAddress! + sent, bytes.count - sent)
                guard count > 0 else { throw Failure.refused("it stopped listening") }
                sent += count
            }
        }
    }
}

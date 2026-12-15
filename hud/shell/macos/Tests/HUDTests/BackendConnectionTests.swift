import XCTest
@testable import HUD

/// The shell's own connection to the backend, against a small stand-in for its control socket: it
/// agrees on a WebSocket, checks that the shell's frames are masked, and echoes each message.
final class BackendConnectionTests: XCTestCase {
    private var folder: URL!

    override func setUpWithError() throws {
        // Short, as a socket's path must be.
        folder = URL(fileURLWithPath: "/tmp/jt-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(
            at: BackendConnection.socket(data: folder).deletingLastPathComponent(), withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws { try? FileManager.default.removeItem(at: folder) }

    func testLinesGoBothWaysInOrderWhateverTheirSize() throws {
        let server = try StandInSocket(at: BackendConnection.socket(data: folder))
        defer { server.stop() }
        let connection = try BackendConnection(to: BackendConnection.socket(data: folder))
        let lines = ["{\"id\":1}", String(repeating: "é", count: 200), String(repeating: "x", count: 100_000), "last"]
        var heard: [String] = []
        let echoed = expectation(description: "every line comes back")
        let ended = expectation(description: "the connection ends")
        connection.start(onLine: { line in
            heard.append(line)
            if heard.count == lines.count { echoed.fulfill() }
        }, onEnd: { ended.fulfill() })
        lines.forEach(connection.send)
        wait(for: [echoed], timeout: 10)
        XCTAssertEqual(heard, lines)
        connection.close()
        wait(for: [ended], timeout: 10)
    }

    func testABackendThatDoesNotTakeTheConnectionIsAnError() throws {
        let socket = BackendConnection.socket(data: folder)
        XCTAssertThrowsError(try BackendConnection(to: socket), "nothing listens")
        // It closes at once, as a backend does for a process it does not serve.
        let server = try StandInSocket(at: socket, refuses: true)
        defer { server.stop() }
        XCTAssertThrowsError(try BackendConnection(to: socket))
    }
}

private final class StandInSocket: @unchecked Sendable {
    private let listener: Int32

    init(at url: URL, refuses: Bool = false) throws {
        listener = socket(AF_UNIX, SOCK_STREAM, 0)
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: Array(url.path.utf8)) }
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, listen(listener, 1) == 0 else { throw POSIXError(.EADDRINUSE) }
        Thread { [listener] in
            let client = accept(listener, nil, nil)
            guard client >= 0 else { return }
            defer { close(client) }
            if !refuses { Self.serve(client) }
        }.start()
    }

    func stop() { close(listener) }

    private static func serve(_ client: Int32) {
        func take(_ count: Int) -> [UInt8]? {
            var bytes = [UInt8](repeating: 0, count: count), have = 0
            while have < count {
                let got = bytes.withUnsafeMutableBytes { read(client, $0.baseAddress! + have, count - have) }
                guard got > 0 else { return nil }
                have += got
            }
            return bytes
        }
        func give(_ bytes: [UInt8]) {
            var sent = 0
            while sent < bytes.count {
                let count = bytes.withUnsafeBytes { write(client, $0.baseAddress! + sent, bytes.count - sent) }
                guard count > 0 else { return }
                sent += count
            }
        }
        var head = ""
        while !head.hasSuffix("\r\n\r\n") {
            guard let byte = take(1) else { return }
            head.append(Character(UnicodeScalar(byte[0])))
        }
        give(Array("HTTP/1.1 101 Switching Protocols\r\n\r\n".utf8))
        while let start = take(2), start[0] & 0x0F == 1, start[1] & 0x80 != 0 {
            var length = Int(start[1] & 0x7F)
            var size: [UInt8] = []
            if length >= 126 {
                guard let more = take(length == 126 ? 2 : 8) else { return }
                size = more
                length = more.reduce(0) { $0 << 8 | Int($1) }
            }
            guard let mask = take(4), let masked = take(length) else { return }
            give([0x81, start[1] & 0x7F] + size + masked.enumerated().map { $1 ^ mask[$0 % 4] })
        }
    }
}

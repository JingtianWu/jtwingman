import XCTest
@testable import HUD

final class CuaDriverHostTests: XCTestCase {
    /// The daemon runs on the socket JT tells the backend about on attaching.
    func testTheHostKeepsTheDaemonsSocket() throws {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        // A stand-in driver that runs until JT closes its liveness pipe.
        let driver = folder.appendingPathComponent("cua-driver")
        try """
        #!/bin/sh
        exec /bin/cat > /dev/null
        """.write(to: driver, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: driver.path)
        let socket = folder.appendingPathComponent("data/cua/driver.sock").path

        let host = try XCTUnwrap(CuaDriverHost.start(launch: CuaDriverLaunch.make(
            executable: driver,
            cursorThemes: nil,
            socket: socket,
            hostBundleID: "com.jtwingman.jt",
            hostPID: 4242,
            inherited: ["HOME": folder.path])))
        defer { host.stop() }

        XCTAssertEqual(host.socket, socket)
    }

    /// The backend learns JT.app's bundle id and pid on attaching, with the driver's and the desktop
    /// helper's sockets when they run and without them when they do not, so its gate can refuse any
    /// `computer_use` call aimed at JT itself and a look leaves the HUD's windows out.
    func testJTAppNamesItselfOnAttachingWithOrWithoutTheDriver() {
        let withDriver = CuaDriverLaunch.attachParams(
            socket: "/tmp/jt-data/cua/driver.sock", helperSocket: "/tmp/jt-data/desktop/helper.sock",
            hostBundleID: "com.jtwingman.jt", hostPID: 4242)
        let withoutDriver = CuaDriverLaunch.attachParams(
            socket: nil, helperSocket: nil, hostBundleID: "com.jtwingman.jt", hostPID: 4242)

        XCTAssertEqual(withDriver as NSDictionary, [
            "socket": "/tmp/jt-data/cua/driver.sock",
            "helperSocket": "/tmp/jt-data/desktop/helper.sock",
            "bundleId": "com.jtwingman.jt",
            "pid": 4242,
        ] as NSDictionary)
        XCTAssertEqual(withoutDriver as NSDictionary, [
            "bundleId": "com.jtwingman.jt",
            "pid": 4242,
        ] as NSDictionary)
    }
}

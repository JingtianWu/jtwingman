import XCTest
@testable import HUD

final class HudPageFilesTests: XCTestCase {
    private var folder: URL!
    private var root: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent("page-\(UUID().uuidString)")
        root = folder.appendingPathComponent("web", isDirectory: true)
        try FileManager.default.createDirectory(
            at: root.appendingPathComponent("assets"), withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: folder)
    }

    func testResolvesFilesAndErrors() throws {
        try "<h1>Hello</h1>".write(to: root.appendingPathComponent("index.html"), atomically: true, encoding: .utf8)
        try "export {}".write(to: root.appendingPathComponent("assets/index.js"), atomically: true, encoding: .utf8)
        let files = HudPageFiles(root: root)

        let index = files.response(for: HudPageFiles.page)
        XCTAssertEqual(index.mime, "text/html")
        XCTAssertTrue(String(decoding: index.data, as: UTF8.self).contains("Hello"))

        let script = files.response(for: try XCTUnwrap(URL(string: "jt-hud://app/assets/index.js")))
        XCTAssertEqual(script.mime, "application/javascript")
        XCTAssertEqual(String(decoding: script.data, as: UTF8.self), "export {}")

        let invalid = files.response(for: try XCTUnwrap(URL(string: "https://example.com")))
        XCTAssertEqual(invalid.mime, "text/html")
        XCTAssertTrue(String(decoding: invalid.data, as: UTF8.self).contains("Invalid scheme."))

        let otherHost = files.response(for: try XCTUnwrap(URL(string: "jt-hud://other/index.html")))
        XCTAssertTrue(String(decoding: otherHost.data, as: UTF8.self).contains("Unknown host."))

        let missing = files.response(for: try XCTUnwrap(URL(string: "jt-hud://app/missing.js")))
        XCTAssertEqual(missing.mime, "text/html")
        XCTAssertTrue(String(decoding: missing.data, as: UTF8.self).contains("Not Found"))

        XCTAssertEqual(HudPageFiles.textEncodingName(forMimeType: "text/html"), "utf-8")
        XCTAssertNil(HudPageFiles.textEncodingName(forMimeType: "application/octet-stream"))
    }

    func testBlocksSymlinkEscapes() throws {
        let outside = folder.appendingPathComponent("secret.txt")
        try "top-secret".write(to: outside, atomically: true, encoding: .utf8)
        try FileManager.default.createSymbolicLink(
            at: root.appendingPathComponent("index.html"), withDestinationURL: outside)

        let response = HudPageFiles(root: root).response(for: HudPageFiles.page)
        let body = String(decoding: response.data, as: UTF8.self)

        XCTAssertEqual(response.mime, "text/html")
        XCTAssertTrue(body.contains("Forbidden"))
        XCTAssertFalse(body.contains("top-secret"))
    }
}

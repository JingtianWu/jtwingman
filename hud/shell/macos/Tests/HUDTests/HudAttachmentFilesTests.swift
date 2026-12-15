import AppKit
import XCTest
@testable import HUD

@MainActor
final class HudAttachmentFilesTests: XCTestCase {
    private var folder: URL!
    private var root: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        root = folder.appendingPathComponent("attachments")
        try FileManager.default.createDirectory(
            at: root.appendingPathComponent("thread/one"), withIntermediateDirectories: true)
        try Data("0123456789".utf8).write(to: root.appendingPathComponent("thread/one/notes.txt"))
        try Data("secret".utf8).write(to: folder.appendingPathComponent("outside.txt"))
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: folder)
    }

    private func files() -> HudAttachmentFiles {
        HudAttachmentFiles(root: root, page: URL(string: "http://127.0.0.1:5173/")!)
    }

    func testOnlyFilesInsideTheAttachmentsFolderAreServed() throws {
        let files = files()
        let link = root.appendingPathComponent("thread/one/link.txt")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: folder.appendingPathComponent("outside.txt"))

        XCTAssertNotNil(files.storedFile(root.appendingPathComponent("thread/one/notes.txt").path))
        XCTAssertNil(files.storedFile(folder.appendingPathComponent("outside.txt").path))
        XCTAssertNil(files.storedFile(root.appendingPathComponent("thread/one/../../../outside.txt").path))
        XCTAssertNil(files.storedFile(link.path), "a link must not lead out of the folder")
        XCTAssertNil(files.storedFile(root.appendingPathComponent("thread/one").path), "folders are not files")
        XCTAssertNil(files.storedFile("thread/one/notes.txt"), "only absolute paths")
    }

    func testAFileOutsideTheAttachmentsFolderCanOnlyBeShownInFinder() throws {
        let files = files()
        let outside = folder.appendingPathComponent("outside.txt").path
        XCTAssertEqual(files.target(of: .reveal, path: outside)?.path, outside)
        XCTAssertNil(files.target(of: .open, path: outside), "only stored files open")
        XCTAssertNil(files.target(of: .copy, path: outside), "only stored files are copied")
        XCTAssertNil(files.target(of: .reveal, path: folder.appendingPathComponent("missing.txt").path))
        XCTAssertNil(files.target(of: .reveal, path: "outside.txt"), "only absolute paths")
        let stored = root.appendingPathComponent("thread/one/notes.txt").path
        XCTAssertNotNil(files.target(of: .open, path: stored))
    }

    func testAWholeFileComesWithItsTypeAndThePageMayReadIt() throws {
        let file = try XCTUnwrap(files().storedFile(root.appendingPathComponent("thread/one/notes.txt").path))
        let reply = HudAttachmentFiles.response(
            for: URL(string: "jt-attachment://file\(file.path)")!, range: nil,
            origin: HudAttachmentFiles.origin(of: URL(string: "http://127.0.0.1:5173/")!), file: file)

        XCTAssertEqual(reply.response.statusCode, 200)
        XCTAssertEqual(String(decoding: reply.body, as: UTF8.self), "0123456789")
        XCTAssertEqual(reply.response.value(forHTTPHeaderField: "Content-Type"), "text/plain")
        XCTAssertEqual(reply.response.value(forHTTPHeaderField: "Access-Control-Allow-Origin"), "http://127.0.0.1:5173")
        XCTAssertEqual(reply.response.value(forHTTPHeaderField: "Content-Length"), "10")
    }

    func testRangesAreServedAsMediaPlayersAskForThem() throws {
        let file = try XCTUnwrap(files().storedFile(root.appendingPathComponent("thread/one/notes.txt").path))
        func part(_ range: String) -> (Int, String, String?) {
            let reply = HudAttachmentFiles.response(
                for: URL(string: "jt-attachment://file\(file.path)")!, range: range, origin: "null", file: file)
            return (
                reply.response.statusCode, String(decoding: reply.body, as: UTF8.self),
                reply.response.value(forHTTPHeaderField: "Content-Range"))
        }

        XCTAssertEqual(part("bytes=2-4").0, 206)
        XCTAssertEqual(part("bytes=2-4").1, "234")
        XCTAssertEqual(part("bytes=2-4").2, "bytes 2-4/10")
        XCTAssertEqual(part("bytes=7-").1, "789")
        XCTAssertEqual(part("bytes=-3").1, "789")
        XCTAssertEqual(part("bytes=8-100").2, "bytes 8-9/10")
        let partial = HudAttachmentFiles.response(
            for: URL(string: "jt-attachment://file\(file.path)")!, range: "bytes=0-0", origin: "null", file: file)
        XCTAssertEqual(partial.response.value(forHTTPHeaderField: "Access-Control-Expose-Headers"), "Content-Range")
        XCTAssertEqual(part("bytes=10-").0, 416)
        XCTAssertEqual(part("bytes=10-").2, "bytes */10")
    }

    func testAMissingFileIsNotFound() {
        let reply = HudAttachmentFiles.response(
            for: URL(string: "jt-attachment://file/nowhere")!, range: nil, origin: "null", file: nil)
        XCTAssertEqual(reply.response.statusCode, 404)
        XCTAssertTrue(reply.body.isEmpty)
    }

    func testOpeningAndRevealingLeaveTheHudFirst() throws {
        let files = files()
        var left: [String] = []
        files.leaveHud = { _ in left.append("left") }
        let file = try XCTUnwrap(files.storedFile(root.appendingPathComponent("thread/one/notes.txt").path))

        files.perform(.open, on: file)
        files.perform(.reveal, on: file)

        XCTAssertEqual(left, ["left", "left"], "the actions wait for the HUD to collapse")
    }

    func testCopyPutsTheFileItselfOnThePasteboardAndSaysSo() throws {
        let files = files()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name(UUID().uuidString))
        defer { pasteboard.releaseGlobally() }
        files.pasteboard = pasteboard
        let file = try XCTUnwrap(files.storedFile(root.appendingPathComponent("thread/one/notes.txt").path))

        XCTAssertTrue(files.perform(.copy, on: file))

        let copied = pasteboard.readObjects(forClasses: [NSURL.self]) as? [URL]
        XCTAssertEqual(copied?.map(\.standardizedFileURL), [file.standardizedFileURL])
    }

    func testThePDFCheckTellsAPDFThatCanBeDrawnFromOneThatCannot() throws {
        let files = files()
        let valid = root.appendingPathComponent("thread/one/valid.pdf")
        var page = CGRect(x: 0, y: 0, width: 100, height: 100)
        let context = try XCTUnwrap(CGContext(valid as CFURL, mediaBox: &page, nil))
        context.beginPDFPage(nil)
        context.endPDFPage()
        context.closePDF()
        let corrupt = root.appendingPathComponent("thread/one/corrupt.pdf")
        try Data("%PDF-1.4\nnot really a PDF".utf8).write(to: corrupt)

        XCTAssertTrue(files.perform(.checkPDF, on: try XCTUnwrap(files.storedFile(valid.path))))
        XCTAssertFalse(files.perform(.checkPDF, on: try XCTUnwrap(files.storedFile(corrupt.path))))
    }
}

import XCTest
@testable import HUD

final class HudDownloadsTests: XCTestCase {
    private var folder: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: folder)
    }

    func testASavedFileTakesTheSuggestedNameAndALaterOneTheNextFreeName() throws {
        try HudDownloads.save(Data("first".utf8), suggestedFilename: "report.pdf", in: folder)
        try HudDownloads.save(Data("second".utf8), suggestedFilename: "report.pdf", in: folder)
        try HudDownloads.save(Data("third".utf8), suggestedFilename: "report.pdf", in: folder)

        let names = try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted()
        XCTAssertEqual(names, ["report 1.pdf", "report 2.pdf", "report.pdf"])
        XCTAssertEqual(try String(contentsOf: folder.appendingPathComponent("report.pdf"), encoding: .utf8), "first")
        XCTAssertEqual(try String(contentsOf: folder.appendingPathComponent("report 2.pdf"), encoding: .utf8), "third")
    }
}

import XCTest
@testable import HUD

final class BackendFoldersTests: XCTestCase {
    private let home = URL(fileURLWithPath: "/Users/someone")

    func testDataDefaultsToJTFolderAndToolsWorkInHome() {
        XCTAssertEqual(
            BackendFolders.resolve(environment: [:], home: home),
            BackendFolders(data: URL(fileURLWithPath: "/Users/someone/.jtwingman"), working: home))
    }

    func testJTHomeOverridesOnlyTheDataFolder() {
        XCTAssertEqual(
            BackendFolders.resolve(environment: ["JT_HOME": "/tmp/jt-data"], home: home),
            BackendFolders(data: URL(fileURLWithPath: "/tmp/jt-data"), working: home))
    }

    func testEmptyJTHomeCountsAsUnset() {
        XCTAssertEqual(
            BackendFolders.resolve(environment: ["JT_HOME": ""], home: home),
            BackendFolders.resolve(environment: [:], home: home))
    }
}

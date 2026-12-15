import XCTest

/// What JT.app tells macOS about itself, read from the shell's Info.plist.
final class HudInfoPlistTests: XCTestCase {
    private func infoPlist() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Resources/Info.plist")
        let data = try Data(contentsOf: url)
        return try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
    }

    func testJTAsksForSpeechRecognitionAndNamesHeyJTWithTheMicrophone() throws {
        let plist = try infoPlist()
        let speech = try XCTUnwrap(plist["NSSpeechRecognitionUsageDescription"] as? String)
        XCTAssertTrue(speech.contains("Hey JT"))
        XCTAssertTrue(speech.contains("this Mac only"))
        let microphone = try XCTUnwrap(plist["NSMicrophoneUsageDescription"] as? String)
        XCTAssertTrue(microphone.contains("Hey JT"))
    }

    /// Reminders is asked for with full access only (macOS 14's key), never calendars; one Apple
    /// Events string serves every app JT scripts.
    func testJTDescribesRemindersAndAutomation() throws {
        let plist = try infoPlist()
        let reminders = try XCTUnwrap(plist["NSRemindersFullAccessUsageDescription"] as? String)
        XCTAssertTrue(reminders.contains("Reminders"))
        XCTAssertTrue(reminders.contains("never your calendars"))
        XCTAssertNil(plist["NSRemindersUsageDescription"])
        XCTAssertNil(plist["NSCalendarsUsageDescription"])
        XCTAssertNil(plist["NSCalendarsFullAccessUsageDescription"])
        let automation = try XCTUnwrap(plist["NSAppleEventsUsageDescription"] as? String)
        XCTAssertTrue(automation.contains("Notes"))
        XCTAssertTrue(automation.contains("only its own fixed scripts"))
    }

    func testTheMinimumMacOSStaysAt14() throws {
        XCTAssertEqual(try infoPlist()["LSMinimumSystemVersion"] as? String, "14.0")
    }
}

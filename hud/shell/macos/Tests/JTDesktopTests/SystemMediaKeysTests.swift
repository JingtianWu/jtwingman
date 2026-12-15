import AppKit
import Testing
@testable import JTDesktop

/// The events are made and read back here, never posted.
struct SystemMediaKeysTests {
    @Test(arguments: [
        (MediaKey.playPause, [0x10_0A00, 0x10_0B00]),
        (.next, [0x11_0A00, 0x11_0B00]),
        (.previous, [0x12_0A00, 0x12_0B00]),
    ])
    func aPressIsTheKeyGoingDownThenUp(key: MediaKey, words: [Int]) throws {
        let halves = MediaKeyTransition.press(of: key)
        #expect(halves.map(\.direction) == [.down, .up])
        #expect(halves.map(\.dataWord) == words)

        let events = halves.compactMap { $0.makeEvent() }.compactMap(NSEvent.init(cgEvent:))
        #expect(events.map(\.type) == [.systemDefined, .systemDefined])
        #expect(events.map(\.subtype.rawValue) == [8, 8])
        #expect(events.map(\.data1) == words)
    }
}

import AppKit
import IOKit.hidsystem

/// One half of a media key press, as macOS describes it: a system-defined event of the auxiliary
/// control buttons, whose first data word says which key moved and which way.
struct MediaKeyTransition: Equatable {
    enum Direction: CaseIterable {
        case down
        case up
    }

    static let subtype = Int16(NX_SUBTYPE_AUX_CONTROL_BUTTONS)

    let key: MediaKey
    let direction: Direction

    /// A whole press, in the order its halves happen.
    static func press(of key: MediaKey) -> [MediaKeyTransition] {
        Direction.allCases.map { MediaKeyTransition(key: key, direction: $0) }
    }

    /// The key's code in the high half, then a byte for the direction. The lowest byte marks an
    /// automatic repeat, which a single press never has.
    var dataWord: Int {
        let movement = switch direction {
        case .down: NX_KEYDOWN
        case .up: NX_KEYUP
        }
        return key.rawValue << 16 | Int(movement) << 8
    }

    /// The event to post, or nil when macOS doesn't make one.
    func makeEvent() -> CGEvent? {
        NSEvent.otherEvent(
            with: .systemDefined,
            location: .zero,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: 0,
            context: nil,
            subtype: Self.subtype,
            data1: dataWord,
            data2: 0
        )?.cgEvent
    }
}

/// Presses the Mac's media keys for whichever app is playing, as the keyboard does.
public struct SystemMediaKeyPoster: MediaKeyPosting {
    public init() {}

    public func hasPostEventAccess() -> Bool {
        CGPreflightPostEventAccess()
    }

    public func press(_ key: MediaKey) {
        let halves = MediaKeyTransition.press(of: key)
        let events = halves.compactMap { $0.makeEvent() }
        // A key that goes down without coming up would stay held.
        guard events.count == halves.count else { return }
        for event in events {
            event.post(tap: .cghidEventTap)
        }
    }
}

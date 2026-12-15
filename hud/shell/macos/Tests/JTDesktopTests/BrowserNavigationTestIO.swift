import Foundation
import JTWingmanComputerUse

/// Controller integration fixture; timing and fault cases live in the
/// independent BrowserNavigationSequenceTests.
final class BrowserNavigationTestIO: BrowserNavigationIO {
    private var state: BrowserNavigationState
    private let onKey: (String) throws -> Void
    private let onWrite: (String) throws -> Bool

    init(windowID: UInt32 = 42, onKey: @escaping (String) throws -> Void,
         onWrite: @escaping (String) throws -> Bool = { _ in true }) {
        state = BrowserNavigationState(windowID: windowID, tabs: [1], selectedTab: 1,
                                       documentURL: "about:blank")
        self.onKey = onKey
        self.onWrite = onWrite
    }
    func read() -> BrowserNavigationState? { state }
    func windowIDs() -> Set<UInt32> { [state.windowID] }
    func submit() throws -> Bool { try press("return"); return true }
    func write(_ value: String, field: Int) throws -> Bool {
        guard try onWrite(value) else { throw ComputerUseError.stateUnavailable("Unverified test write") }
        state.addressValue = value
        return true
    }
    func press(_ key: String) throws {
        try onKey(key)
        switch key {
        case "command+t": state.tabs.insert(2); state.selectedTab = 2
        case "command+n", "command+shift+n": state.windowID += 1
        case "command+l": state.addressField = 3
        case "return": state.documentURL = state.addressValue?.hasPrefix("http") == true ? state.addressValue : "https://example.com/result"
        default: break
        }
    }
}

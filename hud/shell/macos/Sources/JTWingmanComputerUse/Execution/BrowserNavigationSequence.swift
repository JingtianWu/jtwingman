import Foundation

/// Facts read from browser chrome, never from a screenshot or a model.
public struct BrowserNavigationState: Sendable, Equatable {
    public var windowID: UInt32
    public var tabs: Set<Int>
    public var selectedTab: Int?
    public var implicitSingleTab: Bool
    public var lastTab: Int?
    public var addressField: Int?
    public var addressValue: String?
    public var documentURL: String?

    public init(windowID: UInt32, tabs: Set<Int> = [], selectedTab: Int? = nil,
                implicitSingleTab: Bool = false, lastTab: Int? = nil,
                addressField: Int? = nil, addressValue: String? = nil,
                documentURL: String? = nil) {
        self.windowID = windowID
        self.tabs = tabs
        self.selectedTab = selectedTab
        self.implicitSingleTab = implicitSingleTab
        self.lastTab = lastTab
        self.addressField = addressField
        self.addressValue = addressValue
        self.documentURL = documentURL
    }
}

public protocol BrowserNavigationIO {
    func finish() throws
    func bind(windowID: UInt32) throws
    func read() throws -> BrowserNavigationState?
    func windowIDs() throws -> Set<UInt32>
    /// False means validation rejected the operation before any write was sent.
    func write(_ value: String, field: Int) throws -> Bool
    func press(_ key: String) throws
    /// False means no Return was sent because target validation was not ready.
    func submit() throws -> Bool
}

public extension BrowserNavigationIO { func bind(windowID: UInt32) throws {}; func finish() throws {} }

public struct BrowserNavigationReceipt: Sendable, Equatable, Codable {
    public enum Phase: String, Sendable, Codable {
        case creating, acquiringAddressField, verifyingValue, emptyAddressField, submitting, submitted, observingNavigation
    }
    public let phase: Phase
    public let navigationObserved: Bool
    public let windowID: UInt32?
    public let creationDispatched: Bool
    public let writeDispatched: Bool
    public let submissionDispatched: Bool
    public let diagnostic: String?

    public init(phase: Phase, navigationObserved: Bool, windowID: UInt32?, creationDispatched: Bool,
                writeDispatched: Bool, submissionDispatched: Bool, diagnostic: String?) {
        self.phase = phase; self.navigationObserved = navigationObserved; self.windowID = windowID
        self.creationDispatched = creationDispatched; self.writeDispatched = writeDispatched
        self.submissionDispatched = submissionDispatched; self.diagnostic = diagnostic
    }

    public var submissionCompleted: Bool { phase == .submitted && submissionDispatched }

    public func includingCreation(windowID: UInt32?) -> Self {
        Self(phase: phase, navigationObserved: navigationObserved,
             windowID: self.windowID ?? windowID, creationDispatched: true,
             writeDispatched: writeDispatched, submissionDispatched: submissionDispatched,
             diagnostic: diagnostic)
    }

    enum CodingKeys: String, CodingKey {
        case phase, diagnostic
        case navigationObserved = "navigation_observed"
        case windowID = "window_id"
        case creationDispatched = "creation_dispatched"
        case writeDispatched = "write_dispatched"
        case submissionDispatched = "submission_dispatched"
    }

    public var structuredContent: [String: ToolResultStructuredValue] {
        [
            "phase": .string(phase.rawValue),
            "navigation_observed": .bool(navigationObserved),
            "window_id": windowID.map { .integer(Int64($0)) } ?? .null,
            "creation_dispatched": .bool(creationDispatched),
            "write_dispatched": .bool(writeDispatched),
            "submission_dispatched": .bool(submissionDispatched),
            "diagnostic": diagnostic.map(ToolResultStructuredValue.string) ?? .null,
            "retry_whole_action": .bool(!creationDispatched && !writeDispatched && !submissionDispatched),
        ]
    }
}

/// A bounded local sequence: creation, URL writes and submission happen at
/// most once. Readiness checks and safe focus acquisition may retry locally.
/// Timeout is uncertainty, not permission to repeat a navigation effect.
public struct BrowserNavigationFailure: Error {
    public let underlying: any Error
    public let receipt: BrowserNavigationReceipt
    public init(underlying: any Error, receipt: BrowserNavigationReceipt) {
        self.underlying = underlying; self.receipt = receipt
    }
}

public struct BrowserNavigationSequence {
    private let timeout: Duration
    private let pollInterval: Duration
    private let now: () -> Duration
    private let sleep: (Duration) async throws -> Void

    public init(timeout: Duration = .seconds(5), pollInterval: Duration = .milliseconds(25)) {
        let clock = ContinuousClock()
        let start = clock.now
        self.init(timeout: timeout, pollInterval: pollInterval,
                  now: { start.duration(to: clock.now) },
                  sleep: { try await Task.sleep(for: $0) })
    }

    init(timeout: Duration, pollInterval: Duration, now: @escaping () -> Duration,
         sleep: @escaping (Duration) async throws -> Void) {
        self.timeout = timeout
        self.pollInterval = max(.milliseconds(1), pollInterval)
        self.now = now
        self.sleep = sleep
    }

    public func run(value: String, creationKey: String?, io: any BrowserNavigationIO) async throws -> BrowserNavigationReceipt {
        let result: BrowserNavigationReceipt
        do { result = try await runStages(value: value, creationKey: creationKey, io: io) }
        catch { try? io.finish(); throw error }
        do { try io.finish() }
        catch { throw BrowserNavigationFailure(underlying: error, receipt: result) }
        return result
    }

    private func runStages(value: String, creationKey: String?, io: any BrowserNavigationIO) async throws -> BrowserNavigationReceipt {
        let deadline = now() + timeout
        var phase = BrowserNavigationReceipt.Phase.creating
        var created = false
        var wrote = false
        var submitted = false
        var windowID: UInt32?
        var diagnostic: String?

        func receipt(_ observed: Bool = false) -> BrowserNavigationReceipt {
            BrowserNavigationReceipt(phase: phase, navigationObserved: observed,
                windowID: windowID, creationDispatched: created,
                writeDispatched: wrote, submissionDispatched: submitted,
                diagnostic: diagnostic)
        }
        func read() throws -> BrowserNavigationState? {
            try Task.checkCancellation()
            do { return try io.read() }
            catch let error as ComputerUseError {
                guard case .stateUnavailable = error else { throw error }
                diagnostic = error.description
                return nil
            }
        }
        func wait(_ predicate: (BrowserNavigationState) -> Bool) async throws -> BrowserNavigationState? {
            while true {
                if let state = try read(), predicate(state) { return state }
                let remaining = deadline - now()
                guard remaining > .zero else { return nil }
                try await sleep(min(pollInterval, remaining))
            }
        }

        try Task.checkCancellation()
        guard now() < deadline else { return receipt() }
        // Identify the selected tab before Cmd+T, or positively enumerate all
        // windows before Cmd+N. Unreadable state never means an empty browser.
        let baseline: BrowserNavigationState?
        var existingWindows: Set<UInt32> = []
        if creationKey == "command+t" || creationKey == nil {
            baseline = try await wait { $0.selectedTab != nil }
            guard baseline != nil else {
                diagnostic = diagnostic ?? "The original selected tab could not be identified; no input was sent."
                return receipt()
            }
        } else {
            // An unreadable focused window is not proof that no windows exist.
            // Enumerate before creation so a late Cmd+N cannot target an old one.
            while true {
                do { existingWindows = try io.windowIDs(); break }
                catch let error as ComputerUseError {
                    guard case .stateUnavailable = error else { throw error }
                    diagnostic = error.description
                    guard now() < deadline else { return receipt() }
                    try await sleep(min(pollInterval, deadline - now()))
                }
            }
            baseline = nil
        }
        do {
            guard now() < deadline else { return receipt() }
            if let baseline {
                windowID = baseline.windowID
                try io.bind(windowID: baseline.windowID)
            }
            if let creationKey {
                created = true // Mark before dispatch: a thrown error may follow delivery.
                try io.press(creationKey)
            }
            if let creationKey, creationKey != "command+t" {
                while true {
                    let fresh: Set<UInt32>
                    do { fresh = try io.windowIDs().subtracting(existingWindows) }
                    catch let error as ComputerUseError {
                        guard case .stateUnavailable = error else { throw error }
                        diagnostic = error.description
                        guard now() < deadline else { return receipt() }
                        try await sleep(min(pollInterval, deadline - now()))
                        continue
                    }
                    if fresh.count == 1, let id = fresh.first {
                        windowID = id
                        try io.bind(windowID: id)
                        break
                    }
                    guard now() < deadline else { return receipt() }
                    try await sleep(min(pollInterval, deadline - now()))
                }
            }
            guard let target = try await wait({ state in
                if creationKey == "command+t" {
                    return state.windowID == baseline?.windowID
                        && (baseline?.implicitSingleTab != true || (state.tabs.count >= 2 && state.selectedTab == state.lastTab))
                        && state.selectedTab.map { !(baseline?.tabs.contains($0) ?? true) } == true
                }
                if creationKey != nil { return !existingWindows.contains(state.windowID) && state.selectedTab != nil }
                return state.windowID == baseline?.windowID
            }) else { return receipt() }
            windowID = target.windowID
            try io.bind(windowID: target.windowID)

            func sameTarget(_ state: BrowserNavigationState) -> Bool {
                state.windowID == target.windowID && state.selectedTab == target.selectedTab
            }
            phase = .acquiringAddressField
            try Task.checkCancellation()
            var nextFocusAttempt = now()
            var field: Int?
            while field == nil {
                guard now() < deadline else { return receipt() }
                if let state = try read(), sameTarget(state) {
                    if let candidate = state.addressField {
                        phase = .verifyingValue
                        // A rejected preflight sent no input and may retry.
                        wrote = true
                        if try io.write(value, field: candidate) { field = candidate }
                        else { wrote = false }
                    } else if now() >= nextFocusAttempt {
                        // Focus is idempotent; new-tab initialization can override
                        // an early Cmd+L. Never repeat creation, URL entry or Return.
                        try io.press("command+l")
                        nextFocusAttempt = now() + .milliseconds(100)
                        continue
                    }
                }
                if field == nil { try await sleep(min(pollInterval, max(.zero, deadline - now()))) }
            }
            guard let field else { return receipt() }
            repeat {
                guard now() < deadline else { return receipt() }
                let state = try read()
                guard let ready = state, sameTarget(ready),
                      ready.addressField == field else {
                    phase = .verifyingValue
                    if let state, sameTarget(state), state.addressField == nil,
                       now() >= nextFocusAttempt {
                        try io.press("command+l")
                        nextFocusAttempt = now() + .milliseconds(100)
                    }
                    try await sleep(min(pollInterval, max(.zero, deadline - now())))
                    continue
                }
                guard let addressValue = ready.addressValue,
                      !addressValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                    phase = .emptyAddressField
                    diagnostic = "The address field is empty. Return was not sent."
                    try await sleep(min(pollInterval, max(.zero, deadline - now())))
                    continue
                }
                diagnostic = nil
                phase = .submitting
                try Task.checkCancellation()
                submitted = true
                if try io.submit() { break }
                submitted = false
                try await sleep(min(pollInterval, max(.zero, deadline - now())))
            } while true
            phase = .submitted
            return receipt()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            if let error = error as? ComputerUseError, case .stateUnavailable = error {
                diagnostic = error.description
                return receipt()
            }
            throw BrowserNavigationFailure(underlying: error, receipt: receipt())
        }
    }

}

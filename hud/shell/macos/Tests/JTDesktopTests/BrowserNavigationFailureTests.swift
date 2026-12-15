import Foundation
import Darwin
import Testing
@testable import JTWingmanComputerUse
@testable import JTDesktop

private func check(_ condition: @autoclosure () -> Bool, _ name: String) throws {
    guard condition() else { throw NSError(domain: name, code: 1) }
}
private final class FaultIO: BrowserNavigationIO {
    var keys: [String] = []
    var cleanupFails = false
    func finish() throws { if cleanupFails { throw ComputerUseError.stateUnavailable("injected cleanup failure") } }
    var wrote = false
    var submitted = false
    var created = false
    var bound: UInt32?
    var value = ""
    var failureAfterSubmit = false
    var writeFails = false
    var documentAppears = true
    var readinessFailures = 0
    var privateCreation = false
    func bind(windowID: UInt32) throws { bound = windowID }
    func windowIDs() throws -> Set<UInt32> { created && privateCreation ? [1, 2] : [1] }
    func read() throws -> BrowserNavigationState? {
        if readinessFailures > 0 { readinessFailures -= 1; throw ComputerUseError.stateUnavailable("AX invalid UI element") }
        if submitted && failureAfterSubmit { throw ComputerUseError.appNotFound("injected missing application metadata") }
        // Focus remains on old window; only explicit binding can see the new one.
        return BrowserNavigationState(windowID: bound ?? 1, tabs: created ? [1, 2] : [1], selectedTab: created ? 2 : 1,
            addressField: 3, addressValue: value,
            documentURL: submitted && documentAppears ? value : "chrome://newtab/")
    }
    func write(_ value: String, field: Int) throws -> Bool {
        if writeFails { throw ComputerUseError.stateUnavailable("AX -25202") }
        self.value = value
        wrote = true
        return true
    }
    func press(_ key: String) throws { keys.append(key); created = true }
    func submit() throws -> Bool { keys.append("return"); submitted = true; return true }
}

private struct FailedDestination: RealtimePlacedBrowserDestinationHandling, RealtimeExactWindowBrowserActionDispatching {
    func dispatch(_ arguments: BrowserActionArguments, application: RealtimeResolvedApplication) async throws -> BrowserActionResult {
        try await openPlacedDestination(arguments, application: application)
    }
    func openPlacedDestination(_ arguments: BrowserActionArguments, application: RealtimeResolvedApplication?) async throws -> BrowserActionResult {
        throw BrowserNavigationFailure(underlying: ComputerUseError.stateUnavailable("injected observation loss"),
            receipt: BrowserNavigationReceipt(phase: .observingNavigation, navigationObserved: false, windowID: 123,
                creationDispatched: true, writeDispatched: true, submissionDispatched: true, diagnostic: nil))
    }
}

@Test func browserFailureContractsPreserveEvidenceAndIdentity() async throws {
    let url = "https://example.test/"
    let outcome = try await DesktopToolExecutor(placedBrowserDestinationHandler: FailedDestination()).execute(
        request: .browserAction(.openURL(OpenURLArguments(url: url, openIn: .newTab))),
        context: DesktopToolExecutionContext(resolvedApplications: []))
    if case .browserAction(let result) = outcome {
        try check(result.navigation?.creationDispatched == true && result.navigation?.submissionDispatched == true && result.state == .failed,
                  "root adapter preserves partial navigation evidence on failure")
    } else { throw NSError(domain: "wrong root outcome", code: 1) }
    let chrome = RealtimeResolvedApplication(entry: AppCatalogEntry(name: "Chrome", bundleID: "com.google.Chrome"),
        applicationURL: URL(fileURLWithPath: "/Applications/Google Chrome.app"))
    let exactOutcome = try await DesktopToolExecutor(exactWindowBrowserActionDispatcher: FailedDestination()).execute(
        request: .browserAction(.openURL(OpenURLArguments(url: url, bundleID: chrome.entry.bundleID, windowID: 123))),
        context: DesktopToolExecutionContext(resolvedApplications: [chrome]))
    if case .browserAction(let result) = exactOutcome {
        try check(result.navigation?.submissionDispatched == true && result.state == .failed,
                  "exact-window root adapter preserves partial navigation evidence")
    } else { throw NSError(domain: "wrong exact outcome", code: 1) }
    do {
        let io = FaultIO(); io.cleanupFails = true
        do { _ = try await BrowserNavigationSequence().run(value: url, creationKey: "command+t", io: io); throw NSError(domain: "missing cleanup failure", code: 1) }
        catch let failure as BrowserNavigationFailure {
            try check(failure.receipt.submissionCompleted,
                      "cleanup error cannot erase completed submission")
        }
    }
    do {
        let io = FaultIO(); io.failureAfterSubmit = true
        let receipt = try await BrowserNavigationSequence().run(value: url, creationKey: "command+t", io: io)
        try check(receipt.submissionCompleted, "no post-Return AX read gates submission")
        try check(io.keys == ["command+t", "return"], "submission happens once")
    }
    do {
        let io = FaultIO(); io.privateCreation = true
        let r = try await BrowserNavigationSequence().run(value: url, creationKey: "command+shift+n", io: io)
        try check(r.submissionCompleted && r.windowID == 2 && r.creationDispatched, "new window binds by inventory even when focused window stays old")
    }
    do {
        let io = FaultIO(); io.documentAppears = false
        let r = try await BrowserNavigationSequence(timeout: .milliseconds(40)).run(value: url, creationKey: "command+t", io: io)
        try check(!r.navigationObserved && r.submissionDispatched && io.keys.filter { $0 == "return" }.count == 1, "unacknowledged Return is uncertain and never replayed")
    }
    do {
        let io = FaultIO(); io.readinessFailures = 2
        let r = try await BrowserNavigationSequence().run(value: url, creationKey: "command+t", io: io)
        try check(r.submissionCompleted, "transient AX unreadability recovers within the local deadline")
    }
    do {
        let io = FaultIO(); io.writeFails = true
        let r = try await BrowserNavigationSequence().run(value: url, creationKey: "command+t", io: io)
        try check(!r.navigationObserved && !r.submissionDispatched, "invalid AX element never submits or becomes app termination")
    }
    let process = Process(); process.executableURL = URL(fileURLWithPath: "/bin/sleep"); process.arguments = ["30"]
    try process.run()
    defer { if process.isRunning { process.terminate(); process.waitUntilExit() } }
    let identity = try ProcessIdentity.capture(process.processIdentifier)
    try identity.validate()
    try check(identity.pid == process.processIdentifier, "kernel identity recognizes a live process without AppKit application metadata")
    let replaced = ProcessIdentity(pid: identity.pid, seconds: identity.seconds + 1, microseconds: identity.microseconds)
    do { try replaced.validate(); throw NSError(domain: "replacement accepted", code: 1) }
    catch ComputerUseError.appNotFound {}
    process.terminate(); process.waitUntilExit()
    do { try identity.validate(); throw NSError(domain: "dead process accepted", code: 1) }
    catch ComputerUseError.appNotFound {}
}

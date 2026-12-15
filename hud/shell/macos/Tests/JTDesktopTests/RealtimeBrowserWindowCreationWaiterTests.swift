import CoreGraphics
import Darwin
import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeBrowserWindowCreationWaiterTests {
    @Test func observesOnlyNewWindowsOnTheExactProcess() async throws {
        let existing = creationWindow(id: 1, pid: 77)
        let otherProcess = creationWindow(id: 2, pid: 88)
        let created = creationWindow(id: 3, pid: 77)
        let inspector = SequencedCreationWindowInspector(
            sequences: [
                [existing, otherProcess],
                [existing, otherProcess, created],
            ]
        )
        let waiter = RealtimeBrowserWindowCreationWaiter(
            inspector: inspector,
            timeout: .milliseconds(100),
            pollInterval: .milliseconds(1)
        )
        let baseline = waiter.usableWindowIDs(processIdentifier: 77)

        let result = try await waiter.waitForNewWindow(
            processIdentifier: 77,
            excluding: baseline
        )

        #expect(baseline == [1])
        #expect(result == 3)
    }

    @Test func ambiguityAcceptsOnlyTheNewFocusedWindow() async throws {
        let first = creationWindow(id: 10, pid: 77)
        let second = creationWindow(id: 11, pid: 77)
        let inspector = SequencedCreationWindowInspector(
            sequences: [[first, second]],
            focusedWindowID: 11
        )
        let waiter = RealtimeBrowserWindowCreationWaiter(
            inspector: inspector,
            timeout: .milliseconds(100),
            pollInterval: .milliseconds(1)
        )

        let result = try await waiter.waitForNewWindow(
            processIdentifier: 77,
            excluding: []
        )

        #expect(result == 11)
    }

    @Test func missingOrAmbiguousWindowFailsClosed() async {
        let first = creationWindow(id: 20, pid: 77)
        let second = creationWindow(id: 21, pid: 77)
        let inspector = SequencedCreationWindowInspector(
            sequences: [[first, second]],
            focusedWindowID: nil
        )
        let waiter = RealtimeBrowserWindowCreationWaiter(
            inspector: inspector,
            timeout: .milliseconds(5),
            pollInterval: .milliseconds(1)
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await waiter.waitForNewWindow(
                processIdentifier: 77,
                excluding: []
            )
        }
    }

    @Test func offscreenWindowIsNeverReturnedAsAnActionableHandle()
        async
    {
        let inspector = SequencedCreationWindowInspector(
            sequences: [[creationWindow(
                id: 30,
                pid: 77,
                isOnScreen: false
            )]],
            focusedWindowID: 30
        )
        let waiter = RealtimeBrowserWindowCreationWaiter(
            inspector: inspector,
            timeout: .milliseconds(5),
            pollInterval: .milliseconds(1)
        )

        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await waiter.waitForStartupWindow(
                processIdentifier: 77
            )
        }
    }

    @Test func offscreenBaselineWindowBecomingVisibleIsNotNew() async throws {
        let existing = creationWindow(id: 1, pid: 77)
        let hidden = creationWindow(
            id: 30,
            pid: 77,
            isOnScreen: false
        )
        let revealed = creationWindow(id: 30, pid: 77)
        let created = creationWindow(id: 31, pid: 77)
        let inspector = SequencedCreationWindowInspector(sequences: [
            [existing, hidden],
            [existing, revealed, created],
        ])
        let waiter = RealtimeBrowserWindowCreationWaiter(
            inspector: inspector,
            timeout: .milliseconds(100),
            pollInterval: .milliseconds(1)
        )

        let baseline = waiter.usableWindowIDs(processIdentifier: 77)
        let result = try await waiter.waitForNewWindow(
            processIdentifier: 77,
            excluding: baseline
        )

        #expect(baseline == [1, 30])
        #expect(result == 31)
    }

    @Test func offscreenFocusedWindowIsNotAnActionableHandle() {
        let inspector = SequencedCreationWindowInspector(
            sequences: [[creationWindow(
                id: 30,
                pid: 77,
                isOnScreen: false
            )]],
            focusedWindowID: 30
        )
        let waiter = RealtimeBrowserWindowCreationWaiter(inspector: inspector)

        #expect(waiter.focusedWindowID(processIdentifier: 77) == nil)
    }
}

private final class SequencedCreationWindowInspector:
    @unchecked Sendable,
    ComputerUseWindowInspecting
{
    private let lock = NSLock()
    private var sequences: [[ComputerUseWindowDescriptor]]
    private let focusedWindowID: CGWindowID?

    init(
        sequences: [[ComputerUseWindowDescriptor]],
        focusedWindowID: CGWindowID? = nil
    ) {
        self.sequences = sequences
        self.focusedWindowID = focusedWindowID
    }

    func usableWindows() -> [ComputerUseWindowDescriptor] {
        lock.withLock {
            guard sequences.count > 1 else { return sequences.first ?? [] }
            return sequences.removeFirst()
        }
    }

    func window(
        windowID: CGWindowID
    ) -> ComputerUseWindowDescriptor? {
        lock.withLock {
            sequences.last?.first { $0.windowID == windowID }
        }
    }

    func focusedWindow(
        processIdentifier: pid_t
    ) -> ComputerUseWindowDescriptor? {
        guard let focusedWindowID else { return nil }
        return lock.withLock {
            sequences.last?.first {
                $0.ownerProcessIdentifier == processIdentifier
                    && $0.windowID == focusedWindowID
            }
        }
    }
}

private func creationWindow(
    id: CGWindowID,
    pid: pid_t,
    isOnScreen: Bool = true
) -> ComputerUseWindowDescriptor {
    ComputerUseWindowDescriptor(
        windowID: id,
        ownerProcessIdentifier: pid,
        ownerBundleIdentifier: "com.apple.Safari",
        title: nil,
        isOnScreen: isOnScreen,
        zOrder: Int(id)
    )
}

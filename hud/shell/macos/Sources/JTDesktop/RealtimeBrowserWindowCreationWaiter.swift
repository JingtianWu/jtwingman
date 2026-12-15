import CoreGraphics
import Darwin
import Foundation
import JTWingmanComputerUse

protocol RealtimeBrowserWindowCreationWaiting: Sendable {
    func usableWindowIDs(processIdentifier: pid_t) -> Set<CGWindowID>

    func waitForNewWindow(
        processIdentifier: pid_t,
        excluding baseline: Set<CGWindowID>
    ) async throws -> CGWindowID

    func waitForStartupWindow(
        processIdentifier: pid_t
    ) async throws -> CGWindowID

    func focusedWindowID(processIdentifier: pid_t) -> CGWindowID?
}

struct RealtimeBrowserWindowCreationWaiter:
    RealtimeBrowserWindowCreationWaiting
{
    private let inspector: any ComputerUseWindowInspecting
    private let timeout: Duration
    private let pollInterval: Duration

    init(
        inspector: any ComputerUseWindowInspecting =
            SystemComputerUseWindowInspector(),
        timeout: Duration = .seconds(1),
        pollInterval: Duration = .milliseconds(50)
    ) {
        self.inspector = inspector
        self.timeout = timeout
        self.pollInterval = pollInterval
    }

    func usableWindowIDs(
        processIdentifier: pid_t
    ) -> Set<CGWindowID> {
        Set(inspector.usableWindows().lazy.filter {
            $0.ownerProcessIdentifier == processIdentifier
        }.map(\.windowID))
    }

    func waitForNewWindow(
        processIdentifier: pid_t,
        excluding baseline: Set<CGWindowID>
    ) async throws -> CGWindowID {
        try await waitForCandidate(processIdentifier: processIdentifier) {
            windows in
            windows.filter { !baseline.contains($0.windowID) }
        }
    }

    func waitForStartupWindow(
        processIdentifier: pid_t
    ) async throws -> CGWindowID {
        try await waitForCandidate(processIdentifier: processIdentifier) {
            $0
        }
    }

    func focusedWindowID(
        processIdentifier: pid_t
    ) -> CGWindowID? {
        guard let focused = inspector.focusedWindow(
            processIdentifier: processIdentifier
        ),
              focused.ownerProcessIdentifier == processIdentifier,
              focused.isOnScreen
        else {
            return nil
        }
        return focused.windowID
    }

    private func waitForCandidate(
        processIdentifier: pid_t,
        candidates: ([ComputerUseWindowDescriptor]) ->
            [ComputerUseWindowDescriptor]
    ) async throws -> CGWindowID {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: timeout)
        repeat {
            try Task.checkCancellation()
            try await Task.sleep(for: pollInterval)
            let current = candidates(windows(
                processIdentifier: processIdentifier
            ))
            if current.count == 1, let only = current.first {
                return only.windowID
            }
            if current.count > 1,
               let focused = focusedWindowID(
                   processIdentifier: processIdentifier
               ),
               current.contains(where: { $0.windowID == focused })
            {
                return focused
            }
        } while clock.now < deadline

        throw RealtimeDirectHandlerError.browserCommandDispatchFailed(
            "the selected browser"
        )
    }

    private func windows(
        processIdentifier: pid_t
    ) -> [ComputerUseWindowDescriptor] {
        inspector.usableWindows().filter {
            $0.ownerProcessIdentifier == processIdentifier
                && $0.isOnScreen
        }
    }
}

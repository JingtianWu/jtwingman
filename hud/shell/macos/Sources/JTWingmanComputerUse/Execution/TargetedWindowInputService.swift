import AppKit
import CoreGraphics
import Darwin
import Foundation

let exactWindowFocusPollInterval: TimeInterval = 0.010
let exactWindowFocusTimeout: TimeInterval = 0.400

func waitForExactFocusedWindow(
    processIdentifier: pid_t,
    windowID: CGWindowID,
    timeout: TimeInterval = exactWindowFocusTimeout,
    pollInterval: TimeInterval = exactWindowFocusPollInterval,
    focusedWindowID: @Sendable () -> CGWindowID?
) -> Bool {
    waitForFocusedWindowState(
        timeout: timeout,
        pollInterval: pollInterval,
        focusedWindowID: focusedWindowID,
        isReady: { $0 == windowID }
    )
}

private func waitForFocusedWindowState(
    timeout: TimeInterval,
    pollInterval: TimeInterval,
    focusedWindowID: @Sendable () -> CGWindowID?,
    isReady: (CGWindowID?) -> Bool
) -> Bool {
    let deadline = ProcessInfo.processInfo.systemUptime + timeout
    repeat {
        if isReady(focusedWindowID()) {
            return true
        }
        guard ProcessInfo.processInfo.systemUptime < deadline else {
            return false
        }
        Thread.sleep(forTimeInterval: pollInterval)
    } while true
}

public protocol TargetedWindowInputLeasing: Sendable {
    func pressKey(_ specification: String) throws
    func finish() throws
}

public protocol TargetedWindowInputServicing: Sendable {
    func begin(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing
}

final class TargetedWindowInputLease:
    @unchecked Sendable,
    TargetedWindowInputLeasing
{
    private let postKey: @Sendable (String) throws -> Void
    private let cleanup: @Sendable () -> Bool
    private let releaseFocusSuppression: @Sendable () -> Void
    private let releaseDispatchSlot: @Sendable () -> Void
    private let lock = NSLock()
    private var isFinished = false

    init(
        postKey: @escaping @Sendable (String) throws -> Void,
        cleanup: @escaping @Sendable () -> Bool,
        releaseFocusSuppression: @escaping @Sendable () -> Void,
        releaseDispatchSlot: @escaping @Sendable () -> Void
    ) {
        self.postKey = postKey
        self.cleanup = cleanup
        self.releaseFocusSuppression = releaseFocusSuppression
        self.releaseDispatchSlot = releaseDispatchSlot
    }

    func pressKey(_ specification: String) throws {
        lock.lock()
        guard !isFinished else {
            lock.unlock()
            throw ComputerUseError.stateUnavailable(
                "The exact-window input session has already finished."
            )
        }
        do {
            try Task.checkCancellation()
            try postKey(specification)
            try Task.checkCancellation()
            lock.unlock()
        } catch {
            let wasCancelled = error is CancellationError
            if wasCancelled {
                isFinished = true
            }
            lock.unlock()
            if wasCancelled {
                _ = cleanup()
                releaseFocusSuppression()
                releaseDispatchSlot()
            }
            throw error
        }
    }

    func finish() throws {
        guard markFinished() else { return }
        let restored = cleanup()
        releaseFocusSuppression()
        releaseDispatchSlot()
        guard restored else {
            throw ComputerUseError.stateUnavailable(
                "Exact-window command focus could not be restored."
            )
        }
    }

    deinit {
        guard markFinished() else { return }
        _ = cleanup()
        releaseFocusSuppression()
        releaseDispatchSlot()
    }

    private func markFinished() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !isFinished else { return false }
        isFinished = true
        return true
    }
}

private struct TargetedCommandWindowState: Sendable {
    let processIdentifier: pid_t
    let targetWindowID: CGWindowID
    let originalWindowID: CGWindowID
    let wasFrontmost: Bool
    let targetFocusContext:
        SkyLightEventPoster.SyntheticTargetFocusContext?
    let wasConditioned: Bool
}

/// Binds one exact, live WindowServer window to a serialized routed-input
/// session. The session temporarily binds the process's real command focus to
/// that window while every keyboard event remains independently addressed by
/// its PID and WindowServer ID.
public struct SystemTargetedWindowInputService:
    TargetedWindowInputServicing
{
    private let windowInspector: any ComputerUseWindowInspecting
    private let validateProcess: @Sendable (pid_t) throws -> Void
    private let hasPostEventAccess: @Sendable () -> Bool
    private let validateRoutingCapability: @Sendable () throws -> Void
    private let validateCommandWindowCapability:
        @Sendable () throws -> Void
    private let validateAccessibilityTarget:
        @Sendable (pid_t, CGWindowID) throws -> Void
    private let frontmostProcessIdentifier: @Sendable () -> pid_t?
    private let beginSyntheticFocus: @Sendable (
        pid_t,
        CGWindowID
    ) -> SkyLightEventPoster.SyntheticTargetFocusContext?
    private let endSyntheticFocus: @Sendable (
        SkyLightEventPoster.SyntheticTargetFocusContext
    ) -> Bool
    private let setSyntheticFocus: @Sendable (
        pid_t,
        CGWindowID,
        Bool
    ) -> Bool
    private let makeKeyWindow: @Sendable (
        pid_t,
        CGWindowID
    ) -> Bool
    private let waitForFocusedWindow:
        @Sendable (pid_t, CGWindowID) -> Bool
    private let beginFocusSuppression:
        @Sendable (pid_t) -> (@Sendable () -> Void)?
    private let postKey: @Sendable (
        String,
        pid_t,
        CGWindowID
    ) throws -> Void
    private let settleAfterInput: @Sendable () -> Void
    private let restoresCommandFocus: Bool

    public init(
        windowInspector: any ComputerUseWindowInspecting =
            SystemComputerUseWindowInspector(),
        restoresCommandFocus: Bool = true
    ) {
        self.windowInspector = windowInspector
        self.restoresCommandFocus = restoresCommandFocus
        self.validateProcess = { processIdentifier in
            _ = try TargetedProcessValidation.runningApplication(
                processIdentifier: processIdentifier
            )
        }
        self.hasPostEventAccess = { CGPreflightPostEventAccess() }
        self.validateRoutingCapability = {
            try requireRoutedKeyboardCapability(
                SkyLightEventPoster.routedKeyboardCapability
            )
        }
        self.validateCommandWindowCapability = {
            try requireTargetedCommandWindowCapability(
                SkyLightEventPoster.targetedCommandWindowCapability
            )
        }
        self.validateAccessibilityTarget = { processIdentifier, windowID in
            try ExactWindowAXTarget.validateKeyboardTarget(
                processIdentifier: processIdentifier,
                windowID: windowID
            )
        }
        self.frontmostProcessIdentifier = {
            NSWorkspace.shared.frontmostApplication?.processIdentifier
        }
        self.beginSyntheticFocus = { processIdentifier, windowID in
            SkyLightEventPoster.beginSyntheticTargetFocusImmediately(
                targetPID: processIdentifier,
                windowID: windowID
            )
        }
        self.endSyntheticFocus = {
            SkyLightEventPoster.endSyntheticTargetFocusImmediately($0)
        }
        self.setSyntheticFocus = {
            processIdentifier,
            windowID,
            focused in
            SkyLightEventPoster.setSyntheticTargetFocusImmediately(
                targetPID: processIdentifier,
                windowID: windowID,
                focused: focused
            )
        }
        self.makeKeyWindow = { processIdentifier, windowID in
            SkyLightEventPoster.makeSyntheticKeyWindowImmediately(
                targetPID: processIdentifier,
                windowID: windowID
            )
        }
        self.waitForFocusedWindow = { processIdentifier, windowID in
            waitForExactFocusedWindow(
                processIdentifier: processIdentifier,
                windowID: windowID,
                focusedWindowID: {
                    windowInspector.focusedWindow(
                        processIdentifier: processIdentifier
                    )?.windowID
                }
            )
        }
        self.beginFocusSuppression = { processIdentifier in
            guard let frontmost = NSWorkspace.shared.frontmostApplication,
                  frontmost.processIdentifier != processIdentifier
            else {
                return nil
            }
            let lease = ActionFocusGuard.shared.leaseSuppression(
                targetPid: processIdentifier,
                restoreTo: frontmost
            )
            return {
                Thread.sleep(forTimeInterval: 0.050)
                lease.release()
            }
        }
        self.postKey = { specification, processIdentifier, windowID in
            try InputSimulation.pressKeyRouted(
                specification,
                pid: processIdentifier,
                windowID: windowID
            )
        }
        self.settleAfterInput = {
            Thread.sleep(forTimeInterval: 0.100)
        }
    }

    init(
        windowInspector: any ComputerUseWindowInspecting,
        validateProcess: @escaping @Sendable (pid_t) throws -> Void,
        hasPostEventAccess: @escaping @Sendable () -> Bool = { true },
        validateRoutingCapability:
            @escaping @Sendable () throws -> Void = {},
        validateCommandWindowCapability:
            @escaping @Sendable () throws -> Void = {},
        validateAccessibilityTarget:
            @escaping @Sendable (pid_t, CGWindowID) throws -> Void = { _, _ in },
        frontmostProcessIdentifier: @escaping @Sendable () -> pid_t?,
        beginSyntheticFocus: @escaping @Sendable (
            pid_t,
            CGWindowID
        ) -> SkyLightEventPoster.SyntheticTargetFocusContext?,
        endSyntheticFocus: @escaping @Sendable (
            SkyLightEventPoster.SyntheticTargetFocusContext
        ) -> Bool,
        setSyntheticFocus: @escaping @Sendable (
            pid_t,
            CGWindowID,
            Bool
        ) -> Bool,
        makeKeyWindow: @escaping @Sendable (
            pid_t,
            CGWindowID
        ) -> Bool,
        waitForFocusedWindow:
            (@Sendable (pid_t, CGWindowID) -> Bool)? = nil,
        beginFocusSuppression:
            @escaping @Sendable (pid_t) -> (@Sendable () -> Void)? = { _ in nil },
        postKey: @escaping @Sendable (
            String,
            pid_t,
            CGWindowID
        ) throws -> Void,
        settleAfterInput: @escaping @Sendable () -> Void = {},
        restoresCommandFocus: Bool = true
    ) {
        self.windowInspector = windowInspector
        self.restoresCommandFocus = restoresCommandFocus
        self.validateProcess = validateProcess
        self.hasPostEventAccess = hasPostEventAccess
        self.validateRoutingCapability = validateRoutingCapability
        self.validateCommandWindowCapability =
            validateCommandWindowCapability
        self.validateAccessibilityTarget = validateAccessibilityTarget
        self.frontmostProcessIdentifier = frontmostProcessIdentifier
        self.beginSyntheticFocus = beginSyntheticFocus
        self.endSyntheticFocus = endSyntheticFocus
        self.setSyntheticFocus = setSyntheticFocus
        self.makeKeyWindow = makeKeyWindow
        self.waitForFocusedWindow = waitForFocusedWindow ?? {
            processIdentifier,
            windowID in
            windowInspector.focusedWindow(
                processIdentifier: processIdentifier
            )?.windowID == windowID
        }
        self.beginFocusSuppression = beginFocusSuppression
        self.postKey = postKey
        self.settleAfterInput = settleAfterInput
    }

    public func begin(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing {
        try begin(
            processIdentifier: processIdentifier,
            windowID: windowID,
            acquireDispatchGate: true
        )
    }

    func beginWhileDispatchGateHeld(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws -> any TargetedWindowInputLeasing {
        try begin(
            processIdentifier: processIdentifier,
            windowID: windowID,
            acquireDispatchGate: false
        )
    }

    private func begin(
        processIdentifier: pid_t,
        windowID: CGWindowID,
        acquireDispatchGate: Bool
    ) throws -> any TargetedWindowInputLeasing {
        guard hasPostEventAccess() else {
            throw ComputerUseError.permissionDenied(
                "Accessibility permission is required. Grant Accessibility access to JTWingman, then try again."
            )
        }
        try validateRoutingCapability()
        try validateCommandWindowCapability()

        if acquireDispatchGate {
            try RoutedWindowInputDispatchGate.acquireCancellable(
                processIdentifier: processIdentifier
            )
        }
        var state: TargetedCommandWindowState?
        var releaseFocusSuppression: (@Sendable () -> Void)?
        do {
            try Task.checkCancellation()
            try validateLiveTarget(
                processIdentifier: processIdentifier,
                windowID: windowID
            )
            try validateAccessibilityTarget(processIdentifier, windowID)
            let originalWindow = try validatedFocusedWindow(
                processIdentifier: processIdentifier
            )
            let wasFrontmost = frontmostProcessIdentifier()
                == processIdentifier
            if !wasFrontmost {
                releaseFocusSuppression = beginFocusSuppression(
                    processIdentifier
                )
            }
            var focusContext:
                SkyLightEventPoster.SyntheticTargetFocusContext?
            let wasConditioned = !wasFrontmost
                || originalWindow.windowID != windowID

            state = TargetedCommandWindowState(
                processIdentifier: processIdentifier,
                targetWindowID: windowID,
                originalWindowID: originalWindow.windowID,
                wasFrontmost: wasFrontmost,
                targetFocusContext: nil,
                wasConditioned: wasConditioned
            )

            if wasFrontmost {
                if originalWindow.windowID != windowID {
                    guard setSyntheticFocus(
                        processIdentifier,
                        originalWindow.windowID,
                        false
                    ) else {
                        throw ComputerUseError.stateUnavailable(
                            "The original command-window defocus record could not be posted."
                        )
                    }
                    // These focus records use a background-safe Carbon path
                    // rather than a foreground set-front call. Give AppKit one
                    // readiness-poll tick to consume each queued focus record
                    // before posting its dependent record.
                    Thread.sleep(
                        forTimeInterval: exactWindowFocusPollInterval
                    )
                    guard setSyntheticFocus(
                        processIdentifier,
                        windowID,
                        true
                    ) else {
                        throw ComputerUseError.stateUnavailable(
                            "The exact target focus record could not be posted."
                        )
                    }
                    Thread.sleep(
                        forTimeInterval: exactWindowFocusPollInterval
                    )
                    guard makeKeyWindow(processIdentifier, windowID) else {
                        throw ComputerUseError.stateUnavailable(
                            "The exact target could not be made the command window."
                        )
                    }
                }
            } else {
                guard let context = beginSyntheticFocus(
                    processIdentifier,
                    windowID
                ) else {
                    throw ComputerUseError.stateUnavailable(
                        "Exact-window synthetic focus is unavailable."
                    )
                }
                focusContext = context
                state = TargetedCommandWindowState(
                    processIdentifier: processIdentifier,
                    targetWindowID: windowID,
                    originalWindowID: originalWindow.windowID,
                    wasFrontmost: wasFrontmost,
                    targetFocusContext: focusContext,
                    wasConditioned: wasConditioned
                )
                guard makeKeyWindow(processIdentifier, windowID) else {
                    throw ComputerUseError.stateUnavailable(
                        "The exact target could not be made the command window."
                    )
                }
            }
            guard waitForFocusedWindow(processIdentifier, windowID) else {
                throw ComputerUseError.stateUnavailable(
                    "Timed out waiting for the exact target to become the command window."
                )
            }
            try validateLiveTarget(
                processIdentifier: processIdentifier,
                windowID: windowID
            )
            try validateFocusedTarget(
                processIdentifier: processIdentifier,
                windowID: windowID
            )
            try Task.checkCancellation()
        } catch {
            let restored = state.map {
                cleanupCommandWindow($0)
            } ?? true
            releaseFocusSuppression?()
            if acquireDispatchGate {
                RoutedWindowInputDispatchGate.release(
                    processIdentifier: processIdentifier
                )
            }
            guard restored else {
                throw ComputerUseError.stateUnavailable(
                    "Exact-window setup failed and the original command focus could not be restored."
                )
            }
            throw error
        }

        guard let state else {
            releaseFocusSuppression?()
            if acquireDispatchGate {
                RoutedWindowInputDispatchGate.release(
                    processIdentifier: processIdentifier
                )
            }
            throw ComputerUseError.stateUnavailable(
                "Exact-window command focus was not established."
            )
        }
        let releaseSessionFocusSuppression = releaseFocusSuppression

        return TargetedWindowInputLease(
            postKey: { specification in
                try validateLiveTarget(
                    processIdentifier: processIdentifier,
                    windowID: windowID
                )
                try validateFocusedTarget(
                    processIdentifier: processIdentifier,
                    windowID: windowID
                )
                try postKey(
                    specification,
                    processIdentifier,
                    windowID
                )
            },
            cleanup: {
                if state.wasConditioned {
                    settleAfterInput()
                }
                return cleanupCommandWindow(state)
            },
            releaseFocusSuppression: {
                releaseSessionFocusSuppression?()
            },
            releaseDispatchSlot: {
                if acquireDispatchGate {
                    RoutedWindowInputDispatchGate.release(
                        processIdentifier: processIdentifier
                    )
                }
            }
        )
    }

    private func cleanupCommandWindow(
        _ state: TargetedCommandWindowState
    ) -> Bool {
        if !restoresCommandFocus {
            if let context = state.targetFocusContext {
                _ = endSyntheticFocus(context)
            }
            return true
        }
        let processIsValid: Bool
        do {
            try validateProcess(state.processIdentifier)
            processIsValid = true
        } catch {
            processIsValid = false
        }

        if state.wasFrontmost {
            guard processIsValid else { return false }
            guard state.wasConditioned else { return true }
            return restoreFrontmostCommandWindow(state)
        }
        return restoreBackgroundCommandWindow(
            state,
            processIsValid: processIsValid
        )
    }

    private func restoreFrontmostCommandWindow(
        _ state: TargetedCommandWindowState
    ) -> Bool {
        guard isLiveWindow(
            processIdentifier: state.processIdentifier,
            windowID: state.originalWindowID
        ) else {
            return false
        }
        if focusedWindowID(processIdentifier: state.processIdentifier)
            == state.originalWindowID
        {
            return true
        }

        var postedDefocus = false
        if let focusedWindowID = focusedWindowID(
            processIdentifier: state.processIdentifier
        ),
           focusedWindowID != state.originalWindowID,
           isLiveWindow(
               processIdentifier: state.processIdentifier,
               windowID: focusedWindowID
           )
        {
            guard setSyntheticFocus(
                state.processIdentifier,
                focusedWindowID,
                false
            ) else {
                return false
            }
            postedDefocus = true
        }
        if postedDefocus {
            Thread.sleep(forTimeInterval: exactWindowFocusPollInterval)
        }
        guard setSyntheticFocus(
            state.processIdentifier,
            state.originalWindowID,
            true
        ) else {
            return false
        }
        Thread.sleep(forTimeInterval: exactWindowFocusPollInterval)
        guard makeKeyWindow(
            state.processIdentifier,
            state.originalWindowID
        )
        else { return false }
        return waitForFocusedWindow(
            state.processIdentifier,
            state.originalWindowID
        ) && focusedWindowID(processIdentifier: state.processIdentifier)
            == state.originalWindowID
    }

    private func restoreBackgroundCommandWindow(
        _ state: TargetedCommandWindowState,
        processIsValid: Bool
    ) -> Bool {
        guard let targetFocusContext = state.targetFocusContext else {
            return false
        }
        let targetFocusEnded = endSyntheticFocus(targetFocusContext)
        guard processIsValid else { return false }


        guard isLiveWindow(
            processIdentifier: state.processIdentifier,
            windowID: state.originalWindowID
        ) else {
            return state.originalWindowID == state.targetWindowID && targetFocusEnded
        }
        if focusedWindowID(processIdentifier: state.processIdentifier)
            == state.originalWindowID
        {
            return targetFocusEnded
        }

        guard let originalFocusContext = beginSyntheticFocus(
            state.processIdentifier,
            state.originalWindowID
        ) else {
            return false
        }
        let keyRestored = makeKeyWindow(
            state.processIdentifier,
            state.originalWindowID
        )
        let originalFocusEnded = endSyntheticFocus(originalFocusContext)
        let restorationReady = keyRestored
            && originalFocusEnded
            && waitForFocusedWindow(
                state.processIdentifier,
                state.originalWindowID
            )
        return targetFocusEnded
            && restorationReady
            && focusedWindowID(
                processIdentifier: state.processIdentifier
            ) == state.originalWindowID
    }

    private func validateLiveTarget(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws {
        try validateProcess(processIdentifier)
        guard windowID != 0,
              let window = windowInspector.window(windowID: windowID),
              window.ownerProcessIdentifier == processIdentifier,
              window.isOnScreen
        else {
            throw ComputerUseError.stateUnavailable(
                "The exact-window target is stale, off-screen, or belongs to another process."
            )
        }
    }

    private func validatedFocusedWindow(
        processIdentifier: pid_t
    ) throws -> ComputerUseWindowDescriptor {
        guard let focused = windowInspector.focusedWindow(
            processIdentifier: processIdentifier
        ),
              focused.ownerProcessIdentifier == processIdentifier,
              focused.isOnScreen,
              isLiveWindow(
                  processIdentifier: processIdentifier,
                  windowID: focused.windowID
              )
        else {
            throw ComputerUseError.stateUnavailable(
                "The target process's original focused window is unavailable."
            )
        }
        return focused
    }

    private func validateFocusedTarget(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws {
        guard focusedWindowID(processIdentifier: processIdentifier)
            == windowID
        else {
            throw ComputerUseError.stateUnavailable(
                "The exact target is not the process's command window."
            )
        }
    }

    private func focusedWindowID(
        processIdentifier: pid_t
    ) -> CGWindowID? {
        windowInspector.focusedWindow(
            processIdentifier: processIdentifier
        )?.windowID
    }

    private func isLiveWindow(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) -> Bool {
        guard windowID != 0,
              let window = windowInspector.window(windowID: windowID)
        else {
            return false
        }
        return window.ownerProcessIdentifier == processIdentifier
            && window.isOnScreen
    }
}

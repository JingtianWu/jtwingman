import CoreGraphics
import Foundation

/// A push-to-talk key action, as the shortcut state reports it.
enum VoiceShortcutAction: Sendable, Equatable {
    case pushToTalkDown
    case pushToTalkUp
    case pushToTalkAbort
    case interrupt
}

struct VoiceShortcutBindings: Sendable, Equatable {
    var pushToTalk: CGEventFlags
    var interrupt: CGEventFlags

    static let standard = VoiceShortcutBindings(
        pushToTalk: [.maskControl, .maskAlternate],
        interrupt: [.maskControl, .maskSecondaryFn]
    )
}

enum VoiceShortcutMonitorError: Error, LocalizedError, Sendable {
    case listenPermissionDenied
    case eventTapUnavailable

    var errorDescription: String? {
        switch self {
        case .listenPermissionDenied:
            "Keyboard monitoring permission is required for push-to-talk shortcuts."
        case .eventTapUnavailable:
            "The global voice shortcut monitor could not be started."
        }
    }
}

final class VoiceShortcutMonitor: @unchecked Sendable {
    private enum PushToTalkState {
        case up
        case held
        case suppressedUntilAllUp
    }

    struct State {
        private var pushToTalk = PushToTalkState.up
        private var interruptHeld = false

        init() {}

        mutating func reduce(
            flags: CGEventFlags,
            bindings: VoiceShortcutBindings
        ) -> [VoiceShortcutAction] {
            let monitored: CGEventFlags = [
                .maskShift, .maskControl, .maskAlternate, .maskCommand,
                .maskSecondaryFn,
            ]
            let modifiers = flags.intersection(monitored)
            var actions: [VoiceShortcutAction] = []

            if interruptHeld,
               modifiers.intersection(bindings.interrupt).isEmpty
            {
                interruptHeld = false
            }

            if pushToTalk == .suppressedUntilAllUp {
                if modifiers.isEmpty {
                    pushToTalk = .up
                }
                return actions
            }

            let interruptExact = modifiers == bindings.interrupt
            let overlappingInterrupt = pushToTalk == .held
                && modifiers.contains(.maskSecondaryFn)

            if !interruptHeld, interruptExact || overlappingInterrupt {
                if pushToTalk == .held {
                    pushToTalk = .suppressedUntilAllUp
                    actions.append(.pushToTalkAbort)
                }
                interruptHeld = true
                actions.append(.interrupt)
                return actions
            }

            switch pushToTalk {
            case .up:
                if modifiers == bindings.pushToTalk {
                    pushToTalk = .held
                    actions.append(.pushToTalkDown)
                }
            case .held:
                if !modifiers.isSuperset(of: bindings.pushToTalk) {
                    pushToTalk = .up
                    actions.append(.pushToTalkUp)
                }
            case .suppressedUntilAllUp:
                break
            }
            return actions
        }

        mutating func resetAfterTapInterruption()
            -> [VoiceShortcutAction]
        {
            var actions: [VoiceShortcutAction] = []
            if pushToTalk == .held {
                actions.append(.pushToTalkAbort)
            }
            pushToTalk = .suppressedUntilAllUp
            interruptHeld = false
            return actions
        }
    }

    private let bindings: VoiceShortcutBindings
    private let lock = NSLock()
    private let runLoopQueue = DispatchQueue(
        label: "jtwingman.hud.voice-shortcuts.run-loop",
        qos: .userInitiated
    )
    private let actionQueue = DispatchQueue(
        label: "jtwingman.hud.voice-shortcuts.actions",
        qos: .userInitiated
    )
    private var state = State()
    private var handler: (@Sendable (VoiceShortcutAction) -> Void)?
    private var eventTap: CFMachPort?
    private var runLoop: CFRunLoop?
    private var startupError: VoiceShortcutMonitorError?
    private var started = false
    private var stopRequested = false
    private var runLoopStopped: DispatchSemaphore?
    private var deliveryGeneration: UInt64 = 0

    init(bindings: VoiceShortcutBindings = .standard) {
        self.bindings = bindings
    }

    func start(
        handler: @escaping @Sendable (VoiceShortcutAction) -> Void
    ) throws {
        guard CGPreflightListenEventAccess() || CGRequestListenEventAccess()
        else {
            throw VoiceShortcutMonitorError.listenPermissionDenied
        }

        let shouldStart = lock.withLock { () -> Bool in
            guard !started else { return false }
            deliveryGeneration &+= 1
            state = State()
            started = true
            stopRequested = false
            self.handler = handler
            startupError = nil
            return true
        }
        guard shouldStart else { return }

        let ready = DispatchSemaphore(value: 0)
        let stopped = DispatchSemaphore(value: 0)
        lock.withLock { runLoopStopped = stopped }
        runLoopQueue.async { [weak self] in
            guard let self else {
                ready.signal()
                stopped.signal()
                return
            }
            let mask = CGEventMask(1) << CGEventType.flagsChanged.rawValue
            guard let tap = CGEvent.tapCreate(
                tap: .cgSessionEventTap,
                place: .headInsertEventTap,
                options: .listenOnly,
                eventsOfInterest: mask,
                callback: voiceShortcutEventTapCallback,
                userInfo: Unmanaged.passUnretained(self).toOpaque()
            ), let source = CFMachPortCreateRunLoopSource(nil, tap, 0)
            else {
                self.lock.withLock {
                    self.startupError = .eventTapUnavailable
                    self.started = false
                    self.stopRequested = false
                    self.handler = nil
                    self.runLoopStopped = nil
                }
                ready.signal()
                stopped.signal()
                return
            }
            let currentRunLoop = CFRunLoopGetCurrent()
            self.lock.withLock {
                self.eventTap = tap
                self.runLoop = currentRunLoop
            }
            CFRunLoopAddSource(currentRunLoop, source, .commonModes)
            CGEvent.tapEnable(tap: tap, enable: true)
            ready.signal()
            if !self.lock.withLock({ self.stopRequested }) {
                CFRunLoopRun()
            }
            CGEvent.tapEnable(tap: tap, enable: false)
            CFRunLoopRemoveSource(currentRunLoop, source, .commonModes)
            self.lock.withLock {
                self.eventTap = nil
                self.runLoop = nil
                self.started = false
                self.stopRequested = false
                self.handler = nil
            }
            stopped.signal()
        }
        ready.wait()
        if let error = lock.withLock({ startupError }) {
            throw error
        }
    }

    func stop() {
        let resources = lock.withLock {
            () -> (CFMachPort?, CFRunLoop?, DispatchSemaphore?) in
            deliveryGeneration &+= 1
            handler = nil
            stopRequested = true
            let stopped = runLoopStopped
            runLoopStopped = nil
            return (eventTap, runLoop, stopped)
        }
        if let tap = resources.0 {
            CGEvent.tapEnable(tap: tap, enable: false)
        }
        if let runLoop = resources.1 {
            CFRunLoopStop(runLoop)
            CFRunLoopWakeUp(runLoop)
        }
        resources.2?.wait()
    }

    fileprivate func receive(type: CGEventType, event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            let output = lock.withLock {
                state.resetAfterTapInterruption()
            }
            dispatch(output)
            if let tap = lock.withLock({ eventTap }) {
                CGEvent.tapEnable(tap: tap, enable: true)
            }
            return
        }
        guard type == .flagsChanged else { return }
        let output = lock.withLock {
            state.reduce(
                flags: event.flags,
                bindings: bindings
            )
        }
        dispatch(output)
    }

    private func dispatch(_ actions: [VoiceShortcutAction]) {
        guard !actions.isEmpty else { return }
        let generation = lock.withLock { () -> UInt64? in
            guard handler != nil else { return nil }
            return deliveryGeneration
        }
        guard let generation else { return }
        for action in actions {
            actionQueue.async { [weak self] in
                guard let self else { return }
                let handler = self.lock.withLock {
                    self.deliveryGeneration == generation
                        ? self.handler
                        : nil
                }
                handler?(action)
            }
        }
    }
}

private func voiceShortcutEventTapCallback(
    proxy: CGEventTapProxy,
    type: CGEventType,
    event: CGEvent,
    userInfo: UnsafeMutableRawPointer?
) -> Unmanaged<CGEvent>? {
    guard let userInfo else { return Unmanaged.passUnretained(event) }
    let monitor = Unmanaged<VoiceShortcutMonitor>
        .fromOpaque(userInfo).takeUnretainedValue()
    monitor.receive(type: type, event: event)
    return Unmanaged.passUnretained(event)
}

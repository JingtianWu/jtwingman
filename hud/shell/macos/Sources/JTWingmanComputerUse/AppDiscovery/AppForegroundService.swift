import AppKit
import Foundation

public protocol AppForegroundServicing: Sendable {
    func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor

    func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor
}

public enum AppForegroundError: Error, Sendable, Equatable {
    case launchTimedOut
    case activationRejected
    case activationTimedOut(wasAlreadyRunning: Bool)
    case terminatedBeforeActivation
}

struct AppForegroundTimingPolicy: Sendable, Equatable {
    static let standard = AppForegroundTimingPolicy(
        warmTimeout: .seconds(5),
        coldTimeout: .seconds(45)
    )

    let warmTimeout: Duration
    let coldTimeout: Duration

    func timeout(wasAlreadyRunning: Bool) -> Duration {
        wasAlreadyRunning ? warmTimeout : coldTimeout
    }
}

final class AppLaunchWaiter: @unchecked Sendable {
    private typealias Continuation = CheckedContinuation<
        NSRunningApplication,
        any Error
    >

    private let lock = NSLock()
    private var result: Result<NSRunningApplication, any Error>?
    private var continuation: Continuation?
    private var timeoutTask: Task<Void, Never>?

    @MainActor
    func wait(
        timeout: Duration,
        start: () -> Void
    ) async throws -> NSRunningApplication {
        try await withTaskCancellationHandler {
            try Task.checkCancellation()
            return try await withCheckedThrowingContinuation { continuation in
                let timeoutTask = Task { [weak self] in
                    do {
                        try await Task.sleep(for: timeout)
                        self?.resolve(.failure(
                            AppForegroundError.launchTimedOut
                        ))
                    } catch {
                        // Completion or cancellation cancels the timeout task.
                    }
                }
                let storedResult: Result<
                    NSRunningApplication,
                    any Error
                >? = lock.withLock {
                    if let result {
                        return result
                    }
                    self.continuation = continuation
                    self.timeoutTask = timeoutTask
                    return nil
                }
                if let storedResult {
                    timeoutTask.cancel()
                    continuation.resume(with: storedResult)
                    return
                }
                if Task.isCancelled {
                    resolve(.failure(CancellationError()))
                    return
                }
                start()
            }
        } onCancel: {
            resolve(.failure(CancellationError()))
        }
    }

    func resolve(
        _ result: Result<NSRunningApplication, any Error>
    ) {
        let completion: (Continuation?, Task<Void, Never>?) = lock.withLock {
            guard self.result == nil else { return (nil, nil) }
            self.result = result
            let completion = (continuation, timeoutTask)
            continuation = nil
            timeoutTask = nil
            return completion
        }
        completion.1?.cancel()
        completion.0?.resume(with: result)
    }
}

struct AppActivationState {
    let isFrontmost: Bool
    let isTerminated: Bool
    let isFinishedLaunching: Bool
}

@MainActor
final class AppActivationWaiter {
    private let application: NSRunningApplication
    private let requestsActivation: Bool
    private let timeoutError: AppForegroundError
    private let state: () -> AppActivationState
    private let unhide: () -> Void
    private let activate: () -> Bool
    private let observesApplicationChanges: Bool
    private var continuation: CheckedContinuation<Void, any Error>?
    private var activeObservation: NSKeyValueObservation?
    private var terminationObservation: NSKeyValueObservation?
    private var finishedLaunchingObservation: NSKeyValueObservation?
    private var timeoutTask: Task<Void, Never>?
    private var isFinishedLaunching = false
    private var retriesActivationAfterLaunch = false
    private var isFinished = false

    init(
        application: NSRunningApplication,
        wasAlreadyRunning: Bool,
        requestsActivation: Bool,
        state: (() -> AppActivationState)? = nil,
        unhide: (() -> Void)? = nil,
        activate: (() -> Bool)? = nil,
        observesApplicationChanges: Bool = true
    ) {
        self.application = application
        self.requestsActivation = requestsActivation
        timeoutError = .activationTimedOut(
            wasAlreadyRunning: wasAlreadyRunning
        )
        self.state = state ?? {
            AppActivationState(
                isFrontmost: NSWorkspace.shared.frontmostApplication?
                    .processIdentifier == application.processIdentifier,
                isTerminated: application.isTerminated,
                isFinishedLaunching: application.isFinishedLaunching
            )
        }
        self.unhide = unhide ?? { application.unhide() }
        self.activate = activate ?? { application.activate(options: []) }
        self.observesApplicationChanges = observesApplicationChanges
    }

    func wait(timeout: Duration) async throws {
        try await withTaskCancellationHandler {
            try Task.checkCancellation()
            try await withCheckedThrowingContinuation { continuation in
                self.continuation = continuation
                if observesApplicationChanges {
                    activeObservation = application.observe(
                        \.isActive,
                        options: [.new]
                    ) { [weak self] _, change in
                        guard change.newValue == true else { return }
                        Task { @MainActor in
                            self?.finishIfResolved()
                        }
                    }
                    terminationObservation = application.observe(
                        \.isTerminated,
                        options: [.new]
                    ) { [weak self] _, change in
                        guard change.newValue == true else { return }
                        Task { @MainActor in
                            self?.finishIfResolved()
                        }
                    }
                    if requestsActivation {
                        finishedLaunchingObservation = application.observe(
                            \.isFinishedLaunching,
                            options: [.new]
                        ) { [weak self] _, change in
                            guard change.newValue == true else { return }
                            Task { @MainActor in
                                self?.applicationDidFinishLaunching()
                            }
                        }
                    }
                }
                timeoutTask = Task { @MainActor [weak self] in
                    do {
                        try await Task.sleep(for: timeout)
                        guard let self else { return }
                        finishIfResolved(fallback: timeoutError)
                    } catch {
                        // Completion or cancellation cancels the timeout task.
                    }
                }

                if Task.isCancelled {
                    finish(.failure(CancellationError()))
                    return
                }
                if finishIfResolved() {
                    return
                }
                guard requestsActivation else { return }
                requestActivation()
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                self?.finish(.failure(CancellationError()))
            }
        }
    }

    @discardableResult
    private func finishIfResolved(
        fallback: AppForegroundError? = nil
    ) -> Bool {
        guard !isFinished else { return true }
        let current = state()
        self.isFinishedLaunching = self.isFinishedLaunching
            || current.isFinishedLaunching
        if current.isTerminated {
            finish(.failure(AppForegroundError.terminatedBeforeActivation))
            return true
        }
        if current.isFrontmost {
            finish(.success(()))
            return true
        }
        if let fallback {
            finish(.failure(fallback))
            return true
        }
        return false
    }

    private func requestActivation() {
        guard !isFinished else { return }
        let launchWasFinished = isFinishedLaunching
        unhide()
        if activate() {
            finishIfResolved()
            return
        }
        if finishIfResolved() { return }
        if launchWasFinished {
            finish(.failure(AppForegroundError.activationRejected))
        } else if isFinishedLaunching {
            requestActivation()
        } else {
            retriesActivationAfterLaunch = true
        }
    }

    private func applicationDidFinishLaunching() {
        guard !isFinished else { return }
        isFinishedLaunching = true
        guard retriesActivationAfterLaunch else { return }
        retriesActivationAfterLaunch = false
        if finishIfResolved() { return }
        requestActivation()
    }

    private func finish(_ result: Result<Void, any Error>) {
        guard !isFinished else { return }
        isFinished = true
        activeObservation?.invalidate()
        terminationObservation?.invalidate()
        finishedLaunchingObservation?.invalidate()
        timeoutTask?.cancel()
        activeObservation = nil
        terminationObservation = nil
        finishedLaunchingObservation = nil
        timeoutTask = nil
        let continuation = continuation
        self.continuation = nil
        continuation?.resume(with: result)
    }
}

public struct SystemAppForegroundService: AppForegroundServicing, Sendable {
    private let timing: AppForegroundTimingPolicy

    public init() {
        timing = .standard
    }

    init(timing: AppForegroundTimingPolicy) {
        self.timing = timing
    }

    public func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        try validate(bundleIdentifier: bundleIdentifier)

        guard let appURL = await MainActor.run(body: {
            NSWorkspace.shared.urlForApplication(
                withBundleIdentifier: bundleIdentifier
            )
        }) else {
            throw ComputerUseError.appNotFound(bundleIdentifier)
        }

        let existingApplication = await preferredRunningApplication(
            bundleIdentifier: bundleIdentifier
        )
        let wasAlreadyRunning = existingApplication != nil
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(
            by: timing.timeout(wasAlreadyRunning: wasAlreadyRunning)
        )

        let runningApplication: NSRunningApplication
        if let existingApplication {
            runningApplication = existingApplication
        } else {
            runningApplication = try await openApplication(
                at: appURL,
                timeout: try remainingTime(
                    until: deadline,
                    clock: clock,
                    timeoutError: .launchTimedOut
                )
            )
        }

        return try await ensureFrontmost(
            runningApplication,
            fallbackBundleIdentifier: bundleIdentifier,
            wasAlreadyRunning: wasAlreadyRunning,
            // NSWorkspace already requested activation for a cold launch.
            // Only an existing application needs a direct activation request.
            requestsActivation: wasAlreadyRunning,
            deadline: deadline,
            clock: clock
        )
    }

    public func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        try validate(bundleIdentifier: expectedBundleIdentifier)
        guard processIdentifier > 0,
              let runningApplication = NSRunningApplication(
                  processIdentifier: processIdentifier
              ),
              !runningApplication.isTerminated,
              runningApplication.bundleIdentifier?.caseInsensitiveCompare(
                  expectedBundleIdentifier
              ) == .orderedSame
        else {
            throw ComputerUseError.appNotFound(expectedBundleIdentifier)
        }

        let clock = ContinuousClock()
        let deadline = clock.now.advanced(
            by: timing.timeout(wasAlreadyRunning: true)
        )
        return try await ensureFrontmost(
            runningApplication,
            fallbackBundleIdentifier: expectedBundleIdentifier,
            wasAlreadyRunning: true,
            requestsActivation: true,
            deadline: deadline,
            clock: clock
        )
    }

    private func ensureFrontmost(
        _ runningApplication: NSRunningApplication,
        fallbackBundleIdentifier: String,
        wasAlreadyRunning: Bool,
        requestsActivation: Bool,
        deadline: ContinuousClock.Instant,
        clock: ContinuousClock
    ) async throws -> RunningAppDescriptor {
        try Task.checkCancellation()
        let initialState = await applicationState(runningApplication)
        if initialState.isTerminated {
            throw AppForegroundError.terminatedBeforeActivation
        }
        if initialState.isFrontmost {
            return descriptor(
                for: runningApplication,
                fallbackBundleIdentifier: fallbackBundleIdentifier
            )
        }

        let timeoutError = AppForegroundError.activationTimedOut(
            wasAlreadyRunning: wasAlreadyRunning
        )
        let remaining = try remainingTime(
            until: deadline,
            clock: clock,
            timeoutError: timeoutError
        )
        try await AppActivationWaiter(
            application: runningApplication,
            wasAlreadyRunning: wasAlreadyRunning,
            requestsActivation: requestsActivation
        ).wait(timeout: remaining)

        try Task.checkCancellation()
        return descriptor(
            for: runningApplication,
            fallbackBundleIdentifier: fallbackBundleIdentifier
        )
    }

    private func validate(bundleIdentifier: String) throws {
        guard !bundleIdentifier.isEmpty else {
            throw ComputerUseError.invalidArguments(
                "Missing app bundle identifier."
            )
        }
        guard !AppSafetyPolicy.isBlocked(
            bundleIdentifier: bundleIdentifier
        ) else {
            throw AppSafetyPolicy.permissionDenied(
                bundleIdentifier: bundleIdentifier
            )
        }
    }

    @MainActor
    private func openApplication(
        at appURL: URL,
        timeout: Duration
    ) async throws -> NSRunningApplication {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        configuration.createsNewApplicationInstance = false
        configuration.addsToRecentItems = false

        let waiter = AppLaunchWaiter()
        return try await waiter.wait(timeout: timeout) {
            NSWorkspace.shared.openApplication(
                at: appURL,
                configuration: configuration
            ) { application, error in
                if let error {
                    waiter.resolve(.failure(
                        ComputerUseError.stateUnavailable(
                            "Launch failed: \(error.localizedDescription)"
                        )
                    ))
                } else if let application {
                    waiter.resolve(.success(application))
                } else {
                    waiter.resolve(.failure(
                        ComputerUseError.stateUnavailable(
                            "Launch failed: no app returned by LaunchServices."
                        )
                    ))
                }
            }
        }
    }

    private func remainingTime(
        until deadline: ContinuousClock.Instant,
        clock: ContinuousClock,
        timeoutError: AppForegroundError
    ) throws -> Duration {
        let now = clock.now
        guard now < deadline else { throw timeoutError }
        return now.duration(to: deadline)
    }

    @MainActor
    private func applicationState(
        _ application: NSRunningApplication
    ) -> (isFrontmost: Bool, isTerminated: Bool) {
        (
            NSWorkspace.shared.frontmostApplication?.processIdentifier
                == application.processIdentifier,
            application.isTerminated
        )
    }

    private func descriptor(
        for application: NSRunningApplication,
        fallbackBundleIdentifier: String
    ) -> RunningAppDescriptor {
        RunningAppDescriptor(
            name: AppDiscovery.appName(application),
            bundleIdentifier: application.bundleIdentifier
                ?? fallbackBundleIdentifier,
            pid: application.processIdentifier,
            runningApplication: application
        )
    }

    @MainActor
    private func preferredRunningApplication(
        bundleIdentifier: String
    ) -> NSRunningApplication? {
        let applications = NSRunningApplication.runningApplications(
            withBundleIdentifier: bundleIdentifier
        ).filter { !$0.isTerminated }
        return applications.first(where: \.isActive)
            ?? applications.max {
                ($0.launchDate ?? .distantPast)
                    < ($1.launchDate ?? .distantPast)
            }
    }
}

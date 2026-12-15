import AppKit
import CoreGraphics
import Darwin
import Foundation

struct ActionWindowEvent: Equatable {
    let windowID: CGWindowID
    let pid: pid_t
    let appName: String
    let title: String
}

struct ActionWindowChanges: Equatable {
    let newWindows: [ActionWindowEvent]
    let foregroundChanged: Bool

    static let noChange = ActionWindowChanges(newWindows: [], foregroundChanged: false)

    var needsRestore: Bool {
        foregroundChanged || !newWindows.isEmpty
    }

    var resultSuffix: String {
        guard needsRestore else {
            return ""
        }

        guard !newWindows.isEmpty else {
            return "\n\n🔀 Action caused a different app to become frontmost."
        }

        let grouped = Dictionary(grouping: newWindows, by: \.appName)
        let summaries = grouped
            .keys
            .sorted()
            .map { appName in
                let titles = (grouped[appName] ?? [])
                    .map(\.title)
                    .filter { !$0.isEmpty }
                    .map { "\"\($0)\"" }
                return titles.isEmpty ? appName : "\(appName) (\(titles.joined(separator: ", ")))"
            }
        return "\n\n🪟 Action opened new window(s): \(summaries.joined(separator: "; "))."
    }
}

struct ActionWindowChangeSnapshot: @unchecked Sendable {
    private let detectImplementation: () -> ActionWindowChanges

    init(detect: @escaping () -> ActionWindowChanges) {
        self.detectImplementation = detect
    }

    func detect() -> ActionWindowChanges {
        detectImplementation()
    }
}

enum ActionWindowChangeDetector {
    static let defaultTimeout: TimeInterval = 1.0
    static let defaultPollInterval: TimeInterval = 0.050

    static func snapshot(
        priorFrontmost: NSRunningApplication?,
        suppressFocusChanges: Bool = true
    ) -> ActionWindowChangeSnapshot {
        let state = LiveActionWindowChangeSnapshot(
            windowIDs: Set(layerZeroWindows().map(\.windowID)),
            frontmostPID: priorFrontmost?.processIdentifier,
            lease: suppressFocusChanges ? priorFrontmost.map {
                ActionFocusGuard.shared.leaseSuppression(targetPid: nil, restoreTo: $0)
            } : nil
        )
        return ActionWindowChangeSnapshot {
            state.detect()
        }
    }

    private static func layerZeroWindows() -> [SnapshotWindowRecord] {
        SnapshotWindowRecord.allWindows().filter { $0.layer == 0 }
    }
}

private final class LiveActionWindowChangeSnapshot {
    private let windowIDs: Set<CGWindowID>
    private let frontmostPID: pid_t?
    private let lease: ActionFocusSuppressionLease?
    private let lock = NSLock()
    private var didDetect = false

    init(windowIDs: Set<CGWindowID>, frontmostPID: pid_t?, lease: ActionFocusSuppressionLease?) {
        self.windowIDs = windowIDs
        self.frontmostPID = frontmostPID
        self.lease = lease
    }

    func detect(
        timeout: TimeInterval = ActionWindowChangeDetector.defaultTimeout,
        pollInterval: TimeInterval = ActionWindowChangeDetector.defaultPollInterval
    ) -> ActionWindowChanges {
        lock.lock()
        let alreadyDetected = didDetect
        didDetect = true
        lock.unlock()

        guard !alreadyDetected else {
            return .noChange
        }
        defer {
            lease?.release()
        }

        let deadline = Date().addingTimeInterval(timeout)
        repeat {
            Thread.sleep(forTimeInterval: pollInterval)

            let current = SnapshotWindowRecord.allWindows().filter { $0.layer == 0 }
            let newWindows = current
                .filter { !windowIDs.contains($0.windowID) }
                .map { record in
                    ActionWindowEvent(
                        windowID: record.windowID,
                        pid: record.pid,
                        appName: NSRunningApplication(processIdentifier: record.pid)?.localizedName ?? "\(record.pid)",
                        title: record.title ?? ""
                    )
                }
            let foregroundChanged = frontmostPID.map {
                NSWorkspace.shared.frontmostApplication?.processIdentifier != $0
            } ?? false

            if !newWindows.isEmpty || foregroundChanged {
                return ActionWindowChanges(newWindows: newWindows, foregroundChanged: foregroundChanged)
            }
        } while Date() < deadline

        return .noChange
    }
}

private struct ActionFocusSuppressionHandle: Hashable {
    let id = UUID()
}

private enum ActionFocusSuppressionContext {
    @TaskLocal static var targetPID: pid_t?
}

final class ActionFocusSuppressionLease: @unchecked Sendable {
    private let dispatcher: ActionFocusDispatcher
    private let handle: ActionFocusSuppressionHandle
    private let lock = NSLock()
    private var released = false

    fileprivate init(dispatcher: ActionFocusDispatcher, handle: ActionFocusSuppressionHandle) {
        self.dispatcher = dispatcher
        self.handle = handle
    }

    func release() {
        lock.lock()
        let alreadyReleased = released
        released = true
        lock.unlock()

        guard !alreadyReleased else {
            return
        }
        dispatcher.remove(handle: handle)
    }

    deinit {
        release()
    }
}

final class ActionFocusGuard: @unchecked Sendable {
    static let shared = ActionFocusGuard()
    private let dispatcher = ActionFocusDispatcher()

    private init() {}

    func withFocusSuppressed<T>(
        targetPid: pid_t?,
        priorFrontmost: NSRunningApplication?,
        origin _: String,
        action: () throws -> T
    ) rethrows -> T {
        if let targetPid,
           ActionFocusSuppressionContext.targetPID == targetPid
        {
            return try action()
        }
        guard let targetPid,
              let priorFrontmost,
              targetPid != priorFrontmost.processIdentifier
        else {
            return try action()
        }

        let lease = leaseSuppression(targetPid: targetPid, restoreTo: priorFrontmost)
        do {
            let result = try action()
            Thread.sleep(forTimeInterval: 0.050)
            lease.release()
            return result
        } catch {
            Thread.sleep(forTimeInterval: 0.050)
            lease.release()
            throw error
        }
    }

    func withFocusSuppressed<T>(
        targetPid: pid_t?,
        priorFrontmost: NSRunningApplication?,
        origin _: String,
        settleInterval: TimeInterval,
        action: () async throws -> T
    ) async rethrows -> T {
        guard let targetPid,
              let priorFrontmost,
              targetPid != priorFrontmost.processIdentifier
        else {
            return try await action()
        }

        let lease = leaseSuppression(
            targetPid: targetPid,
            restoreTo: priorFrontmost
        )
        defer {
            settleCompoundFocusSuppression(for: settleInterval)
            lease.release()
        }
        return try await ActionFocusSuppressionContext
            .$targetPID.withValue(targetPid) {
                try await action()
            }
    }

    private func settleCompoundFocusSuppression(
        for interval: TimeInterval
    ) {
        Thread.sleep(forTimeInterval: interval)
    }

    func leaseSuppression(targetPid: pid_t?, restoreTo: NSRunningApplication) -> ActionFocusSuppressionLease {
        dispatcher.leaseSuppression(targetPid: targetPid, restoreTo: restoreTo)
    }
}

private final class ActionFocusDispatcher: @unchecked Sendable {
    private struct Entry {
        let targetPid: pid_t?
        let restoreTo: NSRunningApplication
    }

    private let lock = NSLock()
    private var entries: [ActionFocusSuppressionHandle: Entry] = [:]
    private var observer: NSObjectProtocol?

    func leaseSuppression(targetPid: pid_t?, restoreTo: NSRunningApplication) -> ActionFocusSuppressionLease {
        let handle = ActionFocusSuppressionHandle()
        BrowserActionDiagnostic.record("focus_lease_begin", ["target": String(describing: targetPid), "restore": String(restoreTo.processIdentifier), "handle": handle.id.uuidString])

        lock.lock()
        entries[handle] = Entry(targetPid: targetPid, restoreTo: restoreTo)
        let needsObserver = observer == nil
        lock.unlock()

        if needsObserver {
            installObserver()
        }

        return ActionFocusSuppressionLease(dispatcher: self, handle: handle)
    }

    func remove(handle: ActionFocusSuppressionHandle) {
        BrowserActionDiagnostic.record("focus_lease_end", ["handle": handle.id.uuidString])
        lock.lock()
        entries.removeValue(forKey: handle)
        let shouldRemoveObserver = entries.isEmpty
        let token = observer
        if shouldRemoveObserver {
            observer = nil
        }
        lock.unlock()

        if shouldRemoveObserver, let token {
            NSWorkspace.shared.notificationCenter.removeObserver(token)
        }
    }

    private func installObserver() {
        let token = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification,
            object: nil,
            queue: nil
        ) { [weak self] note in
            self?.handleActivation(note: note)
        }

        lock.lock()
        if observer == nil {
            observer = token
            lock.unlock()
        } else {
            lock.unlock()
            NSWorkspace.shared.notificationCenter.removeObserver(token)
        }
    }

    private func handleActivation(note: Notification) {
        guard
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
        else {
            return
        }

        let activatedPID = app.processIdentifier
        BrowserActionDiagnostic.record("activation", ["pid": String(activatedPID)])

        lock.lock()
        let restoreCandidate = entries.values.first { entry in
            if let targetPid = entry.targetPid {
                return targetPid == activatedPID
            }
            return activatedPID != entry.restoreTo.processIdentifier
        }?.restoreTo
        lock.unlock()

        guard let restoreCandidate else {
            return
        }

        DispatchQueue.main.async {
            BrowserActionDiagnostic.record("focus_restore", ["from": String(activatedPID), "to": String(restoreCandidate.processIdentifier)])
            _ = restoreCandidate.activate(options: [])
        }
    }
}

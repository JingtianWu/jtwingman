import ApplicationServices
import AppKit
import CoreGraphics
import Darwin
import Foundation

/// A live, process-owned WindowServer window suitable for exact-window
/// computer-use operations.
public struct ComputerUseWindowDescriptor: Sendable, Equatable {
    public let windowID: CGWindowID
    public let ownerProcessIdentifier: pid_t
    public let ownerBundleIdentifier: String
    public let title: String?
    public let isOnScreen: Bool
    public let zOrder: Int

    public init(
        windowID: CGWindowID,
        ownerProcessIdentifier: pid_t,
        ownerBundleIdentifier: String,
        title: String?,
        isOnScreen: Bool,
        zOrder: Int
    ) {
        self.windowID = windowID
        self.ownerProcessIdentifier = ownerProcessIdentifier
        self.ownerBundleIdentifier = ownerBundleIdentifier
        self.title = title
        self.isOnScreen = isOnScreen
        self.zOrder = zOrder
    }
}

public protocol ComputerUseWindowInspecting: Sendable {
    func usableWindows() -> [ComputerUseWindowDescriptor]
    func window(windowID: CGWindowID) -> ComputerUseWindowDescriptor?
    func focusedWindow(
        processIdentifier: pid_t
    ) -> ComputerUseWindowDescriptor?
}

/// Public facade over the snapshot subsystem's canonical WindowServer records.
/// It intentionally exposes no accessibility tree or window geometry.
public struct SystemComputerUseWindowInspector: ComputerUseWindowInspecting {
    private static let maximumTitleCharacters = 200

    private let isProcessTrusted: @Sendable () -> Bool
    private let readFocusedWindow: @Sendable (pid_t) -> CGWindowID?

    public init() {
        self.init(
            isProcessTrusted: { AXIsProcessTrusted() },
            readFocusedWindow: Self.accessibilityFocusedWindow
        )
    }

    init(
        isProcessTrusted: @escaping @Sendable () -> Bool,
        readFocusedWindow: @escaping @Sendable (pid_t) -> CGWindowID?
    ) {
        self.isProcessTrusted = isProcessTrusted
        self.readFocusedWindow = readFocusedWindow
    }

    public func usableWindows() -> [ComputerUseWindowDescriptor] {
        SnapshotWindowRecord.allWindows().compactMap(Self.descriptor)
    }

    public func window(
        windowID: CGWindowID
    ) -> ComputerUseWindowDescriptor? {
        SnapshotWindowRecord.current(windowID: windowID)
            .flatMap(Self.descriptor)
    }

    /// Nil without Accessibility: reading another app's focus without it makes macOS ask the user
    /// for it, and the runtime context reads this with every message.
    public func focusedWindow(
        processIdentifier: pid_t
    ) -> ComputerUseWindowDescriptor? {
        guard processIdentifier > 0,
              isProcessTrusted(),
              let application = NSRunningApplication(
                  processIdentifier: processIdentifier
              ),
              !application.isTerminated,
              let windowID = readFocusedWindow(processIdentifier)
        else {
            return nil
        }
        return window(windowID: windowID)
    }

    @Sendable private static func accessibilityFocusedWindow(
        of processIdentifier: pid_t
    ) -> CGWindowID? {
        let appElement = AXUIElementCreateApplication(processIdentifier)
        guard let focusedWindow = copyElement(
            appElement,
            attribute: kAXFocusedWindowAttribute as String
        ) else {
            return nil
        }
        return AccessibilitySnapshotBuilder.windowID(of: focusedWindow)
    }

    private static func descriptor(
        for record: SnapshotWindowRecord
    ) -> ComputerUseWindowDescriptor? {
        guard record.layer == 0,
              record.bounds.width > 1,
              record.bounds.height > 1,
              let application = NSRunningApplication(
                  processIdentifier: record.pid
              ),
              !application.isTerminated,
              let bundleIdentifier = application.bundleIdentifier?
                .trimmingCharacters(in: .whitespacesAndNewlines),
              !bundleIdentifier.isEmpty
        else {
            return nil
        }

        let normalizedTitle = record.title?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return ComputerUseWindowDescriptor(
            windowID: record.windowID,
            ownerProcessIdentifier: record.pid,
            ownerBundleIdentifier: bundleIdentifier,
            title: normalizedTitle.flatMap { title in
                title.isEmpty
                    ? nil
                    : String(title.prefix(maximumTitleCharacters))
            },
            isOnScreen: record.isOnScreen,
            zOrder: record.zIndex
        )
    }
}

import AppKit
import CoreGraphics
import Foundation
import JTWingmanComputerUse

/// What a look takes: an optional question about the window, which the backend keeps with the
/// result. A look always captures one current frame.
public struct LookAtScreenArguments: Sendable, Equatable, Codable {
    public static let maximumQuestionLength = 4096

    public let question: String?

    public init(question: String? = nil) {
        self.question = question
    }
}

public enum ScreenLookResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed
    /// Screen Recording is not granted to JT; the look never asks for it.
    case permissionRequired = "permission_required"
}

/// A captured window, PNG encoded.
public struct ScreenLookImage: Sendable, Equatable {
    public static let mimeType = "image/png"

    public let pngData: Data

    public init(pngData: Data) {
        self.pngData = pngData
    }
}

/// What a look saw: the window's app and title, with its image beside the JSON result. The app
/// name and title come from the window and are data, not instructions.
public struct ScreenLookResult: Sendable, Equatable, Encodable {
    public let state: ScreenLookResultState
    public let message: String
    public let app: String?
    public let title: String?
    public let image: ScreenLookImage?

    public init(
        state: ScreenLookResultState,
        message: String,
        app: String? = nil,
        title: String? = nil,
        image: ScreenLookImage? = nil
    ) {
        self.state = state
        self.message = message
        self.app = app
        self.title = title
        self.image = image
    }

    enum CodingKeys: String, CodingKey {
        case state
        case message
        case app
        case title
    }
}

public extension ScreenLookResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

/// One window as the window server lists it, front to back. A value the list leaves out counts
/// as zero or empty, so such a window is never picked.
public struct ScreenLookWindowRecord: Sendable, Equatable {
    public let windowID: CGWindowID
    public let pid: pid_t
    public let layer: Int
    public let alpha: Double
    public let sharingState: Int
    public let bounds: CGRect?
    public let ownerName: String
    public let title: String

    public static func records(from infoList: [[String: Any]]) -> [ScreenLookWindowRecord] {
        infoList.map { info in
            let bounds = (info[kCGWindowBounds as String] as? NSDictionary).flatMap {
                CGRect(dictionaryRepresentation: $0 as CFDictionary)
            }
            return ScreenLookWindowRecord(
                windowID: CGWindowID(truncatingIfNeeded: number(info[kCGWindowNumber as String])?.int64Value ?? 0),
                pid: pid_t(truncatingIfNeeded: number(info[kCGWindowOwnerPID as String])?.int64Value ?? 0),
                layer: number(info[kCGWindowLayer as String])?.intValue ?? 0,
                alpha: number(info[kCGWindowAlpha as String])?.doubleValue ?? 0,
                sharingState: number(info[kCGWindowSharingState as String])?.intValue ?? 0,
                bounds: bounds,
                ownerName: info[kCGWindowOwnerName as String] as? String ?? "",
                title: info[kCGWindowName as String] as? String ?? ""
            )
        }
    }

    private static func number(_ value: Any?) -> NSNumber? {
        value as? NSNumber
    }
}

/// The window a look captures, with the app name and title it is reported under.
public struct ScreenLookWindow: Sendable, Equatable {
    public let windowID: CGWindowID
    public let pid: pid_t
    public let bounds: CGRect
    public let appName: String
    public let title: String
}

public enum ScreenLookCapture: Sendable, Equatable {
    case image(ScreenLookImage)
    case permissionDenied
    case timedOut
    case failed
}

/// The windows on screen, front to back, and the names of their apps.
public protocol ScreenLookWindowSource: Sendable {
    func onScreenWindows() -> [ScreenLookWindowRecord]
    func applicationName(processIdentifier: pid_t) -> String?
}

/// Whether JT holds the Screen Recording grant. Checking never asks for it.
public protocol ScreenCaptureAccessChecking: Sendable {
    func isGranted() -> Bool
}

public protocol ScreenLookWindowCapturing: Sendable {
    func capture(_ window: ScreenLookWindow) async -> ScreenLookCapture
}

public protocol ScreenLookHandling: Sendable {
    func look(_ arguments: LookAtScreenArguments) async throws -> ScreenLookResult
}

/// JT's own processes, whose windows a look and a capture leave out: the helper's, and the
/// HUD's, which the backend names on each request as the attached JT.app named itself. A
/// request that names none means no JT.app is attached, so no HUD is left out.
public final class JTProcesses: @unchecked Sendable {
    /// The helper's own, which the backend's requests name the HUD to.
    public static let shared = JTProcesses()

    private let lock = NSLock()
    private let helper: pid_t
    private var host: pid_t?

    public init(helper: pid_t = ProcessInfo.processInfo.processIdentifier, host: pid_t? = nil) {
        self.helper = helper
        self.host = host
    }

    /// The HUD's process as the latest request names it; `nil` when it names none.
    public func name(host: pid_t?) {
        lock.withLock { self.host = host.flatMap { $0 > 0 ? $0 : nil } }
    }

    public var current: Set<pid_t> {
        lock.withLock { host.map { [helper, $0] } ?? [helper] }
    }
}

/// Looks, read-only, at the topmost window that isn't JT's own: a normal-layer window,
/// visible, shareable, at least 80 points each way, not the Window Server's or the Dock's.
/// JT's own windows are the HUD's (the process the backend names, as JT.app named itself on
/// attaching) and the helper's. Each look checks the grant and captures a fresh frame; nothing
/// is cached, and nothing asks for the grant.
public struct SystemScreenLookHandler: ScreenLookHandling {
    static let minimumWindowSide: CGFloat = 80
    static let maximumAppNameLength = 512
    static let maximumTitleLength = 2048
    private static let systemOwners: Set<String> = ["Window Server", "Dock"]

    private let windows: any ScreenLookWindowSource
    private let access: any ScreenCaptureAccessChecking
    private let capturer: any ScreenLookWindowCapturing
    private let ownProcesses: JTProcesses

    public init(
        windows: any ScreenLookWindowSource = SystemScreenLookWindowSource(),
        access: any ScreenCaptureAccessChecking = SystemScreenCaptureAccess(),
        capturer: any ScreenLookWindowCapturing = WindowCaptureScreenLookCapturer(),
        ownProcesses: JTProcesses = .shared
    ) {
        self.windows = windows
        self.access = access
        self.capturer = capturer
        self.ownProcesses = ownProcesses
    }

    public func look(_ arguments: LookAtScreenArguments) async throws -> ScreenLookResult {
        try Task.checkCancellation()
        guard access.isGranted() else { return Self.permissionRequired }
        guard let window = Self.topmostWindow(
            in: windows.onScreenWindows(),
            excluding: ownProcesses.current,
            applicationName: windows.applicationName(processIdentifier:)
        ) else {
            return ScreenLookResult(
                state: .failed,
                message: "No window that isn't JT's is open on the screen."
            )
        }
        let capture = await capturer.capture(window)
        try Task.checkCancellation()
        switch capture {
        case .image(let image):
            return ScreenLookResult(
                state: .completed,
                message: "Captured the topmost window.",
                app: window.appName,
                title: window.title.isEmpty ? nil : window.title,
                image: image
            )
        case .permissionDenied:
            return Self.permissionRequired
        case .timedOut:
            return ScreenLookResult(
                state: .failed,
                message: "The window could not be captured in time."
            )
        case .failed:
            // A grant revoked during the capture reads as a failure; say so.
            guard access.isGranted() else { return Self.permissionRequired }
            return ScreenLookResult(state: .failed, message: "The window could not be captured.")
        }
    }

    static let permissionRequired = ScreenLookResult(
        state: .permissionRequired,
        message: "Screen Recording permission is required to look at the screen. The user can turn it on for JT in System Settings, Privacy & Security, Screen Recording."
    )

    static func topmostWindow(
        in records: [ScreenLookWindowRecord],
        excluding ownProcesses: Set<pid_t>,
        applicationName: (pid_t) -> String?
    ) -> ScreenLookWindow? {
        for record in records {
            guard record.layer == 0,
                  record.pid > 0,
                  !ownProcesses.contains(record.pid),
                  record.windowID != 0,
                  record.alpha > 0,
                  record.sharingState != Int(CGWindowSharingType.none.rawValue),
                  let bounds = record.bounds,
                  bounds.width >= minimumWindowSide,
                  bounds.height >= minimumWindowSide
            else { continue }
            let owner = normalized(record.ownerName, maximum: maximumAppNameLength)
            guard !owner.isEmpty, !systemOwners.contains(owner) else { continue }
            let localized = normalized(
                applicationName(record.pid) ?? "",
                maximum: maximumAppNameLength
            )
            return ScreenLookWindow(
                windowID: record.windowID,
                pid: record.pid,
                bounds: bounds,
                appName: localized.isEmpty ? owner : localized,
                title: normalized(record.title, maximum: maximumTitleLength)
            )
        }
        return nil
    }

    /// Line breaks and tabs become spaces, runs of spaces one space, cut to `maximum`.
    static func normalized(_ value: String, maximum: Int) -> String {
        var result = ""
        var previousSpace = false
        for character in value {
            let isSpace = character == " " || character == "\n" || character == "\r"
                || character == "\r\n" || character == "\t"
            if isSpace && previousSpace { continue }
            if result.count >= maximum { break }
            result.append(isSpace ? " " : character)
            previousSpace = isSpace
        }
        return result
    }
}

public struct SystemScreenLookWindowSource: ScreenLookWindowSource {
    public init() {}

    public func onScreenWindows() -> [ScreenLookWindowRecord] {
        guard let info = CGWindowListCopyWindowInfo(
            [.optionOnScreenOnly, .excludeDesktopElements],
            kCGNullWindowID
        ) as? [[String: Any]] else {
            return []
        }
        return ScreenLookWindowRecord.records(from: info)
    }

    public func applicationName(processIdentifier: pid_t) -> String? {
        NSRunningApplication(processIdentifier: processIdentifier)?.localizedName
    }
}

public struct SystemScreenCaptureAccess: ScreenCaptureAccessChecking {
    public init() {}

    public func isGranted() -> Bool {
        CGPreflightScreenCaptureAccess()
    }
}

/// Captures with JT's window capture: ScreenCaptureKit with the legacy fallback, within its
/// 5-second deadline, as a PNG of at most 1280 pixels and 900 kB.
public struct WindowCaptureScreenLookCapturer: ScreenLookWindowCapturing {
    public init() {}

    public func capture(_ window: ScreenLookWindow) async -> ScreenLookCapture {
        // The capture waits on its own deadline, so it runs off the concurrency pool's threads.
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(returning: Self.captureWaiting(window))
            }
        }
    }

    private static func captureWaiting(_ window: ScreenLookWindow) -> ScreenLookCapture {
        guard let capture = WindowCapture.resolve(
            for: window.pid,
            titleHint: nil,
            preferredWindowID: window.windowID
        ) else {
            return .failed
        }
        let result = capture.pngResultIfAvailable()
        if let png = result.png {
            return .image(ScreenLookImage(pngData: png.data))
        }
        switch result.diagnostic {
        case "permission_denied": return .permissionDenied
        case "screenshot_capture_timeout": return .timedOut
        default: return .failed
        }
    }
}

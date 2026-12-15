import Foundation

public enum SystemPermissionKind: String, CaseIterable, Sendable {
    case accessibility
    case screenRecording

    public var title: String {
        switch self {
        case .accessibility:
            return "Accessibility"
        case .screenRecording:
            return "Screenshots"
        }
    }

    public var subtitle: String {
        let appName = PermissionSupport.currentBundleDisplayName()
        switch self {
        case .accessibility:
            return "Allows \(appName) to access app interfaces"
        case .screenRecording:
            return "\(appName) uses screenshots to know where to click"
        }
    }

    public var settingsURL: URL {
        switch self {
        case .accessibility:
            return URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")!
        case .screenRecording:
            return URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")!
        }
    }

    public var dragInstruction: String {
        let appName = PermissionSupport.currentBundleDisplayName()
        switch self {
        case .accessibility:
            return "Drag \(appName) above to allow Accessibility"
        case .screenRecording:
            return "Drag \(appName) above to allow Screenshots"
        }
    }

    public var systemSettingsTitle: String {
        switch self {
        case .accessibility:
            return "Accessibility"
        case .screenRecording:
            return "Screen & System Audio Recording"
        }
    }

    public var symbolName: String {
        switch self {
        case .accessibility:
            return "figure.arms.open"
        case .screenRecording:
            return "camera.viewfinder"
        }
    }
}

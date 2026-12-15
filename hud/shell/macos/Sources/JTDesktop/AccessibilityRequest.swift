import ApplicationServices
import Foundation

/// Asks macOS for Accessibility when a tool the user called for first needs it. Only the helper
/// JT.app runs asks, as macOS then names JT; everything else only checks.
public enum AccessibilityRequest {
    /// How each tool's result starts when it failed for want of Accessibility.
    static let refusal = "Accessibility permission is required"
    /// What the model tells the user, beside macOS's dialog, which cannot explain itself.
    static let explanation = "macOS asks the user to allow JT. It works once JT is turned on in "
        + "System Settings > Privacy & Security > Accessibility; tell the user, and try again after that."

    private static let lock = NSLock()
    nonisolated(unsafe) private static var asked = false

    /// Shows macOS's dialog, once for as long as the helper runs.
    @Sendable public static func ask() {
        let isFirst = lock.withLock {
            defer { asked = true }
            return !asked
        }
        guard isFirst else { return }
        _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
    }
}

extension DesktopToolResult {
    /// The result with the explanation added when it failed for want of Accessibility; nil for any
    /// other result.
    var explainingAccessibility: DesktopToolResult? {
        func explained(_ message: String) -> String? {
            message.hasPrefix(AccessibilityRequest.refusal)
                ? "\(message) \(AccessibilityRequest.explanation)" : nil
        }
        switch self {
        case .closeWindow(let result):
            return explained(result.message).map {
                .closeWindow(CloseWindowResult(state: result.state, message: $0))
            }
        case .browserAction(let result):
            return explained(result.message).map {
                .browserAction(BrowserActionResult(
                    state: result.state, message: $0, bundleID: result.bundleID,
                    windowID: result.windowID, navigation: result.navigation))
            }
        case .mediaControl(let result):
            return explained(result.message).map {
                .mediaControl(MediaControlResult(
                    state: result.state, message: $0, nowPlaying: result.nowPlaying))
            }
        case .openApp, .openFile, .findFiles, .reminders, .notes, .lookAtScreen:
            return nil
        }
    }
}

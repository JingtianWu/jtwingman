import AppKit
import Foundation

enum SystemSettingsURLSupport {
    enum PrivacyPane: String {
        case microphone = "Microphone"
        /// Speech Recognition, which "Hey JT" needs.
        case speechRecognition = "SpeechRecognition"
        case accessibility = "Accessibility"
        /// Input Monitoring, which the talk and stop keys need.
        case inputMonitoring = "ListenEvent"
    }

    static func settingsCandidates(for pane: PrivacyPane) -> [String] {
        [
            "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane.rawValue)",
            "x-apple.systempreferences:com.apple.preference.security",
        ]
    }

    static func openPrivacySettings(for pane: PrivacyPane) {
        self.openFirst(self.settingsCandidates(for: pane))
    }

    static func openFirst(_ candidates: [String]) {
        for candidate in candidates {
            if let url = URL(string: candidate), NSWorkspace.shared.open(url) {
                return
            }
        }
    }
}

import Foundation

/// The "Hey JT" wake word in the app: its turns are the talk keys' own, and the page turns it
/// on and off and acts on its problems.
extension AppDelegate {
    /// Joins the wake word to the talk keys' turns and applies the saved setting.
    func connectWakeWord() {
        voice.onWakeWordAction = { [weak self] action in self?.talkTurns.handle(action) ?? false }
        voice.setWakeWord(voiceSettings.wakeWord)
    }

    /// The page's wake-word messages.
    func handleWakeWordSetting(_ body: [String: Any]) {
        switch body["type"] as? String {
        case "set-wake-word":
            guard let on = body["on"] as? Bool else {
                log("wake word setting ignored: not on or off")
                sendVoiceSnapshot()
                return
            }
            guard on != voiceSettings.wakeWord else { return }
            voiceSettings.wakeWord = on
            voice.setWakeWord(on)
            sendVoiceSnapshot()
        case "retry-wake-word":
            voice.retryWakeWord()
        case "open-speech-recognition-settings":
            SystemSettingsURLSupport.openPrivacySettings(for: .speechRecognition)
            voice.watchForSpeechRecognitionAccess()
        default:
            break
        }
    }
}

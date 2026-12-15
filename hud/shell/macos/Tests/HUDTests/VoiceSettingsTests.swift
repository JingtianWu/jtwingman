import XCTest
@testable import HUD

final class VoiceSettingsTests: XCTestCase {
    private let suiteName = "jt.hud.tests.voice-settings.\(UUID().uuidString)"
    private let builtIn = AudioInputDeviceDescriptor(uid: "BuiltInMicrophoneDevice", name: "MacBook Pro Microphone")
    private let headset = AudioInputDeviceDescriptor(uid: "headset-uid", name: "WH-1000XM6")

    override func tearDown() {
        UserDefaults().removePersistentDomain(forName: suiteName)
        super.tearDown()
    }

    @MainActor
    private func makeSettings() -> VoiceSettings {
        let defaults = UserDefaults(suiteName: suiteName)!
        defaults.removePersistentDomain(forName: suiteName)
        return VoiceSettings(defaults: defaults)
    }

    @MainActor
    func testChoosingAMicrophoneKeepsItsNameAndSystemDefaultClearsIt() throws {
        let settings = makeSettings()
        XCTAssertTrue(settings.selectMicrophone(builtIn.uid, from: [builtIn, headset]))
        XCTAssertEqual(settings.microphoneID, builtIn.uid)
        XCTAssertEqual(settings.microphoneName, builtIn.name)

        XCTAssertTrue(settings.selectMicrophone(nil, from: [builtIn, headset]))
        XCTAssertEqual(settings.microphoneID, "")
        XCTAssertEqual(settings.microphoneName, "")
    }

    @MainActor
    func testAnUnavailableMicrophoneIsRefusedAndTheChoiceStays() {
        let settings = makeSettings()
        XCTAssertTrue(settings.selectMicrophone(headset.uid, from: [builtIn, headset]))
        XCTAssertFalse(settings.selectMicrophone("gone-uid", from: [builtIn, headset]))
        XCTAssertEqual(settings.microphoneID, headset.uid)
    }

    @MainActor
    func testTheSnapshotKeepsADisconnectedChoiceWithItsName() throws {
        let settings = makeSettings()
        XCTAssertTrue(settings.selectMicrophone(headset.uid, from: [builtIn, headset]))
        let snapshot = VoiceSnapshot(settings: settings, devices: [builtIn], problem: .microphoneFailed)
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any])
        let microphone = try XCTUnwrap(json["microphone"] as? [String: Any])
        XCTAssertEqual(microphone["selectedId"] as? String, headset.uid)
        XCTAssertEqual(microphone["selectedName"] as? String, headset.name)
        XCTAssertEqual((microphone["devices"] as? [[String: String]])?.map { $0["id"] }, [builtIn.uid])
        XCTAssertEqual(json["problem"] as? String, "microphone-failed")
    }

    @MainActor
    func testTheSnapshotWritesTheSystemDefaultAndNoProblemAsNull() throws {
        let settings = makeSettings()
        let snapshot = VoiceSnapshot(settings: settings, devices: [builtIn], problem: nil)
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any])
        let microphone = try XCTUnwrap(json["microphone"] as? [String: Any])
        XCTAssertTrue(microphone["selectedId"] is NSNull)
        XCTAssertTrue(microphone["selectedName"] is NSNull)
        XCTAssertTrue(json["problem"] is NSNull)
    }

    @MainActor
    func testHeyJTProblemsReachThePageWhileTheBarsKeepHearing() throws {
        let settings = makeSettings()
        let problems: [(VoiceProblem, String)] = [
            (.speechRecognitionDenied, "speech-recognition-denied"),
            (.wakeWordUnavailable, "wake-word-unavailable"),
            (.wakeWordFailed, "wake-word-failed"),
            (.microphoneSilent, "microphone-silent"),
        ]
        for (problem, name) in problems {
            let snapshot = VoiceSnapshot(settings: settings, devices: [builtIn], problem: problem)
            let json = try XCTUnwrap(
                JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any])
            XCTAssertEqual(json["problem"] as? String, name)
            // The talk keys still work, so the bars don't show failed.
            var tracker = HudStateTracker()
            _ = tracker.apply(.sessionStarted)
            XCTAssertNil(tracker.apply(.microphone(hears: !problem.stopsHearing)), "\(problem)")
            XCTAssertEqual(tracker.state, .idle, "\(problem)")
        }
    }

    @MainActor
    func testUntilAMicrophoneIsChosenJTListensToTheMacsOwnAndShowsIt() throws {
        let settings = makeSettings()
        XCTAssertEqual(settings.listeningMicrophoneUID(builtIn: builtIn.uid), builtIn.uid)
        let snapshot = VoiceSnapshot(
            settings: settings, devices: [builtIn, headset], problem: nil, builtInMicrophoneID: builtIn.uid)
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any])
        let microphone = try XCTUnwrap(json["microphone"] as? [String: Any])
        XCTAssertEqual(microphone["selectedId"] as? String, builtIn.uid)
        XCTAssertEqual(microphone["selectedName"] as? String, builtIn.name)
    }

    @MainActor
    func testAChosenMicrophoneOrSystemDefaultReplacesTheMacsOwn() {
        let settings = makeSettings()
        XCTAssertTrue(settings.selectMicrophone(headset.uid, from: [builtIn, headset]))
        XCTAssertEqual(settings.listeningMicrophoneUID(builtIn: builtIn.uid), headset.uid)
        // System Default follows macOS's input, a headset's microphone included.
        XCTAssertTrue(settings.selectMicrophone(nil, from: [builtIn, headset]))
        XCTAssertNil(settings.listeningMicrophoneUID(builtIn: builtIn.uid))
    }

    @MainActor
    func testWithoutABuiltInMicrophoneJTFollowsTheSystemDefault() {
        XCTAssertNil(makeSettings().listeningMicrophoneUID(builtIn: nil))
    }

    @MainActor
    func testPushToTalkIsTheDefaultAndTheChosenModeIsKept() {
        let settings = makeSettings()
        XCTAssertEqual(settings.inputMode, .pushToTalk)
        settings.inputMode = .alwaysListening
        XCTAssertEqual(VoiceSettings(defaults: UserDefaults(suiteName: suiteName)!).inputMode, .alwaysListening)
    }

    @MainActor
    func testTheWakeWordIsOffUntilTurnedOnAndTheChoiceIsKept() throws {
        let settings = makeSettings()
        XCTAssertFalse(settings.wakeWord)
        var json = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: JSONEncoder().encode(VoiceSnapshot(settings: settings, devices: [builtIn], problem: nil)))
                as? [String: Any])
        XCTAssertEqual(json["wakeWord"] as? Bool, false)

        settings.wakeWord = true
        let reopened = VoiceSettings(defaults: UserDefaults(suiteName: suiteName)!)
        XCTAssertTrue(reopened.wakeWord)
        json = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: JSONEncoder().encode(VoiceSnapshot(settings: reopened, devices: [builtIn], problem: nil)))
                as? [String: Any])
        XCTAssertEqual(json["wakeWord"] as? Bool, true)
    }

    @MainActor
    func testCaptionsAreOnUntilTurnedOffAndTheChoiceIsKept() throws {
        let settings = makeSettings()
        func written(_ settings: VoiceSettings) throws -> Bool? {
            let data = try JSONEncoder().encode(VoiceSnapshot(settings: settings, devices: [builtIn], problem: nil))
            return (try JSONSerialization.jsonObject(with: data) as? [String: Any])?["captions"] as? Bool
        }
        XCTAssertEqual(try written(settings), true)
        settings.captions = false
        XCTAssertEqual(try written(VoiceSettings(defaults: UserDefaults(suiteName: suiteName)!)), false)
    }

    @MainActor
    func testDrawingSoundsAreOnUntilTurnedOffAndTheChoiceIsKept() throws {
        let settings = makeSettings()
        func written(_ settings: VoiceSettings) throws -> Bool? {
            let data = try JSONEncoder().encode(VoiceSnapshot(settings: settings, devices: [builtIn], problem: nil))
            return (try JSONSerialization.jsonObject(with: data) as? [String: Any])?["drawingSounds"] as? Bool
        }
        XCTAssertEqual(try written(settings), true)
        settings.drawingSounds = false
        XCTAssertEqual(try written(VoiceSettings(defaults: UserDefaults(suiteName: suiteName)!)), false)
    }

    @MainActor
    func testTheSnapshotWritesTheInputModeAndKeyboardAccess() throws {
        let settings = makeSettings()
        let snapshot = VoiceSnapshot(settings: settings, devices: [builtIn], problem: nil, keyboardAccessDenied: true)
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot)) as? [String: Any])
        XCTAssertEqual(json["inputMode"] as? String, "pushToTalk")
        XCTAssertEqual(json["keyboardAccessDenied"] as? Bool, true)
    }

    func testBarsFollowATalkTurn() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        XCTAssertEqual(tracker.apply(.talkPressed), .listening)
        XCTAssertEqual(tracker.apply(.talkReleased), .thinking)
        XCTAssertEqual(tracker.apply(.playback(active: true)), .speaking)
        XCTAssertEqual(tracker.apply(.playback(active: false)), .idle)

        _ = tracker.apply(.talkPressed)
        _ = tracker.apply(.talkReleased)
        XCTAssertEqual(tracker.apply(.turnEndedWithoutReply), .idle)

        _ = tracker.apply(.talkPressed)
        XCTAssertEqual(tracker.apply(.talkDiscarded), .idle)
    }

    func testAnEarlierTurnsResultDoesNotEndANewPress() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.talkPressed)
        _ = tracker.apply(.talkReleased)
        _ = tracker.apply(.talkPressed)
        XCTAssertNil(tracker.apply(.turnEndedWithoutReply))
        XCTAssertNil(tracker.apply(.replyEndedSilently))
        XCTAssertEqual(tracker.state, .listening)
    }

    func testPressingDuringJTsReplyListensAndReleasingWaits() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.playback(active: true))
        XCTAssertEqual(tracker.apply(.talkPressed), .listening)
        // The press stops JT's voice.
        XCTAssertNil(tracker.apply(.playback(active: false)))
        XCTAssertEqual(tracker.apply(.talkReleased), .thinking)
    }

    func testBarsShowFailedWhileTheMicrophoneCannotHearAndReturnAfterward() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.playback(active: true))
        XCTAssertEqual(tracker.state, .speaking)

        XCTAssertEqual(tracker.apply(.microphone(hears: false)), .failed)
        // JT keeps talking and typing keeps working, but the bars keep saying JT cannot hear.
        XCTAssertNil(tracker.apply(.playback(active: false)))
        XCTAssertNil(tracker.apply(.textSent))
        XCTAssertEqual(tracker.state, .failed)

        XCTAssertEqual(tracker.apply(.microphone(hears: true)), .thinking)
    }

    func testARecoveredMicrophoneDoesNotHideAFailedSession() {
        var tracker = HudStateTracker()
        _ = tracker.apply(.sessionStarted)
        _ = tracker.apply(.microphone(hears: false))
        XCTAssertNil(tracker.apply(.sessionFailed))
        XCTAssertNil(tracker.apply(.microphone(hears: true)))
        XCTAssertEqual(tracker.state, .failed)
        XCTAssertEqual(tracker.apply(.sessionStarted), .idle)
    }
}

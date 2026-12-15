import Foundation
import XCTest
@testable import HUD

final class WakeWordGateTests: XCTestCase {
    private let heyJT = AppleSpeechWakeWordEngine.triggers

    func testMatchRequiresGapAfterTrigger() {
        let transcript = "hey clawd do thing"
        let segments = makeSegments(
            transcript: transcript,
            words: [
                ("hey", 0.0, 0.1),
                ("clawd", 0.2, 0.1),
                ("do", 0.35, 0.1),
                ("thing", 0.5, 0.1),
            ])
        let config = WakeWordGateConfig(triggers: ["clawd"], minPostTriggerGap: 0.3)
        XCTAssertNil(WakeWordGate.match(transcript: transcript, segments: segments, config: config))
    }

    func testMatchAllowsGapAndExtractsCommand() {
        let transcript = "hey clawd do thing"
        let segments = makeSegments(
            transcript: transcript,
            words: [
                ("hey", 0.0, 0.1),
                ("clawd", 0.2, 0.1),
                ("do", 0.9, 0.1),
                ("thing", 1.1, 0.1),
            ])
        let config = WakeWordGateConfig(triggers: ["clawd"], minPostTriggerGap: 0.3)
        let match = WakeWordGate.match(transcript: transcript, segments: segments, config: config)
        XCTAssertEqual(match?.command, "do thing")
    }

    func testMatchHandlesMultiWordTriggers() {
        let transcript = "hey clawd do it"
        let segments = makeSegments(
            transcript: transcript,
            words: [
                ("hey", 0.0, 0.1),
                ("clawd", 0.2, 0.1),
                ("do", 0.8, 0.1),
                ("it", 1.0, 0.1),
            ])
        let config = WakeWordGateConfig(triggers: ["hey clawd"], minPostTriggerGap: 0.3)
        let match = WakeWordGate.match(transcript: transcript, segments: segments, config: config)
        XCTAssertEqual(match?.command, "do it")
    }

    func testMatchPrefersMostSpecificTriggerWhenOverlapping() {
        let transcript = "hey clawd do it"
        let segments = makeSegments(
            transcript: transcript,
            words: [
                ("hey", 0.0, 0.1),
                ("clawd", 0.2, 0.1),
                ("do", 0.8, 0.1),
                ("it", 1.0, 0.1),
            ])
        let config = WakeWordGateConfig(triggers: ["clawd", "hey clawd"], minPostTriggerGap: 0.3)
        let match = WakeWordGate.match(transcript: transcript, segments: segments, config: config)
        XCTAssertEqual(match?.trigger, "hey clawd")
    }

    func testCommandTextHandlesForeignRangeIndices() {
        let transcript = "hey clawd do thing"
        let other = "do thing"
        let foreignRange = other.range(of: "do")
        let segments = [
            WakeWordSegment(text: "hey", start: 0.0, duration: 0.1, range: transcript.range(of: "hey")),
            WakeWordSegment(text: "clawd", start: 0.2, duration: 0.1, range: transcript.range(of: "clawd")),
            WakeWordSegment(text: "do", start: 0.9, duration: 0.1, range: foreignRange),
            WakeWordSegment(text: "thing", start: 1.1, duration: 0.1, range: nil),
        ]

        let command = WakeWordGate.commandText(
            transcript: transcript,
            segments: segments,
            triggerEndTime: 0.3)

        XCTAssertEqual(command, "do thing")
    }

    func testTrimsAfterTriggerKeepsPostSpeech() {
        XCTAssertEqual(WakeWordText.trimmedAfterTrigger("hey Claude how are you", triggers: ["claude", "openclaw"]), "how are you")
    }

    func testTrimsAfterTriggerReturnsOriginalWhenNoTrigger() {
        XCTAssertEqual(WakeWordText.trimmedAfterTrigger("good morning friend", triggers: ["claude"]), "good morning friend")
    }

    func testTrimsAfterFirstMatchingTrigger() {
        XCTAssertEqual(
            WakeWordText.trimmedAfterTrigger("hello buddy this is after trigger claude also here", triggers: ["buddy", "claude"]),
            "this is after trigger claude also here")
    }

    func testHasNoContentAfterTriggerWhenOnlyTrigger() {
        XCTAssertTrue(WakeWordText.trimmedAfterTrigger("hey openclaw", triggers: ["openclaw"]).isEmpty)
    }

    func testHasContentAfterTriggerWhenSpeechContinues() {
        XCTAssertFalse(WakeWordText.trimmedAfterTrigger("claude write a note", triggers: ["claude"]).isEmpty)
    }

    func testTriggerOnlyAllowsFillerBeforeTrigger() {
        XCTAssertTrue(WakeWordText.isTriggerOnly(transcript: "uh openclaw", triggers: ["openclaw"]))
    }

    func testTriggerOnlyRejectsTrailingWakeWordMentionsInOrdinarySpeech() {
        XCTAssertFalse(WakeWordText.isTriggerOnly(transcript: "tell me about openclaw", triggers: ["openclaw"]))
    }

    func testMatchedTriggerFindsTriggerNotAtTranscriptStart() {
        XCTAssertEqual(WakeWordText.matchedTriggerWord(transcript: "uh openclaw", triggers: ["openclaw"]), "openclaw")
    }

    func testMatchedTriggerRejectsLargerWordSuffixMatches() {
        XCTAssertNil(WakeWordText.matchedTriggerWord(transcript: "uh computers", triggers: ["computer"]))
    }

    func testMatchedTriggerPrefersMostSpecificOverlappingPhrase() {
        XCTAssertEqual(
            WakeWordText.matchedTriggerWord(transcript: "hey openclaw", triggers: ["openclaw", "hey openclaw"]),
            "hey openclaw")
    }

    func testMatchedTriggerHandlesWidthInsensitiveFormsWithoutWhitespaceTokens() {
        XCTAssertEqual(WakeWordText.matchedTriggerWord(transcript: "ＯｐｅｎＣｌａｗ", triggers: ["openclaw"]), "openclaw")
    }

    func testMatchedTriggerHandlesChineseFormsWithoutWhitespaceTokens() {
        XCTAssertEqual(WakeWordText.matchedTriggerWord(transcript: "嘿小爪", triggers: ["小爪"]), "小爪")
    }

    func testTextOnlyFallbackPopulatesMatchedTrigger() {
        let config = WakeWordGateConfig(triggers: ["openclaw"], minCommandLength: 1)
        let match = WakeWordText.textOnlyFallbackMatch(
            transcript: "hey openclaw do thing", triggers: ["openclaw"], config: config)
        XCTAssertEqual(match?.trigger, "openclaw")
    }

    func testTextOnlyFallbackKeepsTheFirstTriggerPhraseWhenLaterWordsMatchAnotherTrigger() {
        let config = WakeWordGateConfig(triggers: ["openclaw", "computer"], minCommandLength: 1)
        let match = WakeWordText.textOnlyFallbackMatch(
            transcript: "openclaw tell me about computer vision", triggers: ["openclaw", "computer"], config: config)
        XCTAssertEqual(match?.trigger, "openclaw")
    }

    func testTextOnlyFallbackRejectsFillerPrefixedLargerWordSuffixMatches() {
        let config = WakeWordGateConfig(triggers: ["computer"], minCommandLength: 1)
        XCTAssertNil(WakeWordText.textOnlyFallbackMatch(transcript: "uh computers", triggers: ["computer"], config: config))
    }

    func testTrimsAfterChineseTriggerKeepsPostSpeech() {
        XCTAssertEqual(WakeWordText.trimmedAfterTrigger("嘿 小爪 帮我打开设置", triggers: ["小爪", "openclaw"]), "帮我打开设置")
    }

    func testTrimsAfterTriggerHandlesWidthInsensitiveForms() {
        XCTAssertEqual(WakeWordText.trimmedAfterTrigger("ＯｐｅｎＣｌａｗ 请帮我", triggers: ["openclaw"]), "请帮我")
    }

    // MARK: - "Hey JT"

    func testHeyJTThenAPauseThenWordsWakesAtTheEndOfJT() {
        for (spoken, words) in [
            ("Hey JT what time is it", [("Hey", 0.0, 0.2), ("JT", 0.25, 0.3)]),
            ("Hey J T what time is it", [("Hey", 0.0, 0.2), ("J", 0.25, 0.1), ("T", 0.4, 0.15)]),
            ("Hey Jay Tee what time is it", [("Hey", 0.0, 0.2), ("Jay", 0.25, 0.15), ("Tee", 0.4, 0.15)]),
        ] {
            let segments = makeSegments(
                transcript: spoken,
                words: words + [("what", 1.2, 0.2), ("time", 1.4, 0.2), ("is", 1.6, 0.1), ("it", 1.7, 0.1)])
            let match = WakeWordGate.match(
                transcript: spoken, segments: segments, config: WakeWordGateConfig(triggers: heyJT))
            XCTAssertEqual(match?.triggerEndTime ?? 0, 0.55, accuracy: 1e-9, spoken)
            XCTAssertEqual(match?.command, "what time is it", spoken)
        }
    }

    func testHeyJTRunStraightIntoWordsIsNoGateMatchButStartsTheTranscript() {
        let spoken = "Hey JT what time is it"
        let segments = makeSegments(
            transcript: spoken,
            words: [("Hey", 0.0, 0.2), ("JT", 0.25, 0.3), ("what", 0.6, 0.2), ("time", 0.8, 0.2), ("is", 1.0, 0.1), ("it", 1.1, 0.1)])
        XCTAssertNil(WakeWordGate.match(transcript: spoken, segments: segments, config: WakeWordGateConfig(triggers: heyJT)))
        XCTAssertEqual(
            WakeWordText.textOnlyFallbackMatch(transcript: spoken, triggers: heyJT, config: WakeWordGateConfig(triggers: heyJT))?.command,
            "what time is it")
        XCTAssertEqual(WakeWordGate.triggerEnd(segments: segments, triggers: heyJT) ?? 0, 0.55, accuracy: 1e-9)
    }

    func testJTMentionedInASentenceDoesNotWake() {
        let spoken = "I told JT about it"
        let segments = makeSegments(
            transcript: spoken,
            words: [("I", 0.0, 0.1), ("told", 0.2, 0.2), ("JT", 0.45, 0.3), ("about", 1.4, 0.2), ("it", 1.6, 0.1)])
        let config = WakeWordGateConfig(triggers: heyJT)
        XCTAssertNil(WakeWordGate.match(transcript: spoken, segments: segments, config: config))
        XCTAssertNil(WakeWordText.textOnlyFallbackMatch(transcript: spoken, triggers: heyJT, config: config))
        XCTAssertFalse(WakeWordText.isTriggerOnly(transcript: "tell me about hey jt", triggers: heyJT))
    }

    func testHeyJTAloneIsTriggerOnlyEvenAfterAFiller() {
        XCTAssertTrue(WakeWordText.isTriggerOnly(transcript: "Hey JT", triggers: heyJT))
        XCTAssertTrue(WakeWordText.isTriggerOnly(transcript: "Um hey JT", triggers: heyJT))
        XCTAssertFalse(WakeWordText.isTriggerOnly(transcript: "Hey JD", triggers: heyJT))
    }

    func testWithoutWordTimesThereIsNoTriggerEnd() {
        let spoken = "Hey JT what"
        let segments = makeSegments(transcript: spoken, words: [("Hey", 0, 0), ("JT", 0, 0), ("what", 0, 0)])
        XCTAssertNil(WakeWordGate.triggerEnd(segments: segments, triggers: heyJT))
    }
}

private func makeSegments(
    transcript: String,
    words: [(String, TimeInterval, TimeInterval)])
-> [WakeWordSegment] {
    var searchStart = transcript.startIndex
    var output: [WakeWordSegment] = []
    for (word, start, duration) in words {
        let range = transcript.range(of: word, range: searchStart..<transcript.endIndex)
        output.append(WakeWordSegment(text: word, start: start, duration: duration, range: range))
        if let range { searchStart = range.upperBound }
    }
    return output
}

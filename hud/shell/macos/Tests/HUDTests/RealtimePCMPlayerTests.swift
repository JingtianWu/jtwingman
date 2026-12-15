import AVFoundation
import XCTest
@testable import HUD

@MainActor
final class RealtimePCMPlayerTests: XCTestCase {
    private let position = RealtimeAudioPosition(replyId: "reply", itemId: "speech", part: 0)

    func testDeviceLatencyDoesNotThrottleScheduling() {
        let device = Device()
        device.player.append(Data(repeating: 1, count: 96_000), at: position)
        device.player.audioDone(position)
        // Two seconds of available PCM is submitted without waiting for the device to play it.
        XCTAssertEqual(device.audio.reduce(0) { $0 + $1.count }, 96_000)
        XCTAssertTrue(device.reports.isEmpty)
    }

    func testDrainPreservesFinalPartialFrameAndAllowsAnotherReply() async throws {
        let device = Device()
        let pcm = Data((0..<1008).map { UInt8($0 % 255) })
        device.player.append(pcm, at: position)
        device.player.audioDone(position)
        XCTAssertEqual(device.audio.reduce(Data(), +), pcm)
        for complete in device.completions { complete() }
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 504, outcome: .completed)]])
        XCTAssertFalse(device.player.active)
        XCTAssertEqual(device.stops, 1)
        let next = RealtimeAudioPosition(replyId: "next", itemId: "next-speech", part: 0)
        device.player.append(Data(repeating: 0, count: 960), at: next)
        device.player.audioDone(next)
        device.completions.last?()
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.reports.last, [RealtimePlaybackItem(position: next, playedFrames: 480, outcome: .completed)])
        XCTAssertEqual(device.prepares, 2)
    }

    func testInterruptionCountsOnlyCompletedSourceFramesAndRejectsLateAudio() async throws {
        let device = Device()
        device.player.append(Data(repeating: 0, count: 9600), at: position)
        device.completions[0]()
        device.completions[1]()
        try await Task.sleep(nanoseconds: 5_000_000)
        device.player.interrupt()
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 960, outcome: .interrupted)]])
        for complete in device.completions { complete() }
        device.player.append(Data(repeating: 0, count: 960), at: position)
        let lateItem = RealtimeAudioPosition(replyId: "reply", itemId: "late-speech", part: 0)
        device.player.append(Data(repeating: 0, count: 960), at: lateItem)
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.audio.count, 10)
        XCTAssertEqual(device.reports.count, 1)
        XCTAssertFalse(device.player.active)
    }

    func testAnItemsFirstPlayedFramesAreReportedOnceBeforeItsResult() async throws {
        let device = Device()
        device.player.append(Data(repeating: 0, count: 9600), at: position)
        device.player.audioDone(position)
        device.completions[0]()
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.playing, [RealtimePlaybackItem(position: position, playedFrames: 480, outcome: .playing)])
        XCTAssertTrue(device.reports.isEmpty)
        for complete in device.completions.dropFirst() { complete() }
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.playing.count, 1)
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 4800, outcome: .completed)]])
    }

    func testEmptyQueueTimeDoesNotAdvanceProgress() async throws {
        let device = Device()
        device.player.append(Data(repeating: 0, count: 960), at: position)
        device.completions[0]()
        try await Task.sleep(nanoseconds: 30_000_000)
        device.player.append(Data(repeating: 0, count: 960), at: position)
        device.player.interrupt()
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 480, outcome: .interrupted)]])
    }

    func testDeviceChangeSettlesOutputAndNextReplyPlays() async throws {
        let device = Device()
        device.player.append(Data(repeating: 0, count: 9600), at: position)
        device.completions[0]()
        try await Task.sleep(nanoseconds: 5_000_000)
        // AVAudioEngine stops itself and flushes queued buffers before delivering its change notification.
        device.running = false
        for complete in device.completions.dropFirst() { complete() }
        try await Task.sleep(nanoseconds: 5_000_000)
        device.player.deviceChanged()
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 480, outcome: .interrupted)]])
        XCTAssertEqual(device.reconnections, 1)
        let next = RealtimeAudioPosition(replyId: "next", itemId: "next-speech", part: 0)
        device.player.append(Data(repeating: 0, count: 960), at: next)
        device.player.audioDone(next)
        device.completions.last?()
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.reports.last, [RealtimePlaybackItem(position: next, playedFrames: 480, outcome: .completed)])
    }

    func testCancelledAudioAnnouncementWithoutPCMSettlesImmediately() {
        let device = Device()
        device.player.started(position)
        device.player.responseCancelled(position.replyId)
        XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 0, outcome: .interrupted)]])
        let next = RealtimeAudioPosition(replyId: "next", itemId: "next-speech", part: 0)
        device.player.append(Data(repeating: 0, count: 960), at: next)
        XCTAssertEqual(device.audio.count, 1)
    }

    func testPreparationAndSchedulingFailuresReportOnceAndReleasePlayback() {
        for failure in [Device.Failure.prepare, .schedule] {
            let device = Device()
            device.failure = failure
            device.player.append(Data(repeating: 0, count: 960), at: position)
            XCTAssertEqual(device.reports, [[RealtimePlaybackItem(position: position, playedFrames: 0, outcome: .failed)]])
            device.player.interrupt()
            XCTAssertEqual(device.reports.count, 1)
            XCTAssertFalse(device.player.active)
            device.failure = nil
            device.player.beginSession()
            device.player.append(Data(repeating: 0, count: 960), at: position)
            XCTAssertTrue(device.player.active)
        }
    }

    func testLaterPartWaitsForEarlierPartTailAndKeepsItsOwnProgress() async throws {
        let device = Device()
        let second = RealtimeAudioPosition(replyId: "reply", itemId: "second", part: 0)
        device.player.append(Data(repeating: 1, count: 480), at: position)
        device.player.append(Data(repeating: 2, count: 960), at: second)
        XCTAssertTrue(device.audio.isEmpty)
        device.player.audioDone(position)
        device.player.audioDone(second)
        XCTAssertEqual(device.audio, [Data(repeating: 1, count: 480), Data(repeating: 2, count: 960)])
        device.completions[0]()
        try await Task.sleep(nanoseconds: 5_000_000)
        device.player.interrupt()
        XCTAssertEqual(device.reports, [
            [RealtimePlaybackItem(position: position, playedFrames: 240, outcome: .completed)],
            [RealtimePlaybackItem(position: second, playedFrames: 0, outcome: .interrupted)],
        ])
    }
    func testALeadInDelaysOnlyTheStartAndLeavesPlayedFramesUnchanged() async throws {
        let device = Device()
        device.player.leadIn = { 0.5 }
        device.player.append(Data(repeating: 0, count: 1920), at: position)
        device.player.audioDone(position)
        for complete in device.completions { complete() }
        try await Task.sleep(nanoseconds: 5_000_000)
        XCTAssertEqual(device.leadIns, [0.5])
        XCTAssertEqual(device.reports.last, [RealtimePlaybackItem(position: position, playedFrames: 960, outcome: .completed)])
    }

    func testJTsOutputChainRaisesSpeechAndKeepsPeaksBelowFullScale() throws {
        // A quiet tone rises by the gain minus the trim; a full-scale tone stays below full scale.
        XCTAssertEqual(try renderedPeak(ofSineAt: 0.01) / 0.01, pow(10, 5 / 20), accuracy: 0.05)
        XCTAssertLessThanOrEqual(try renderedPeak(ofSineAt: 1.0), pow(10, -0.5 / 20))
    }

    private func renderedPeak(ofSineAt amplitude: Float) throws -> Float {
        let engine = AVAudioEngine()
        let player = AVAudioPlayerNode()
        let format = AVAudioFormat(standardFormatWithSampleRate: Voice.sampleRate, channels: 1)!
        _ = RealtimePCMPlayer.attachOutput(player, to: engine, format: format)
        try engine.enableManualRenderingMode(.offline, format: format, maximumFrameCount: 4096)
        let frames = AVAudioFrameCount(Voice.sampleRate)
        let tone = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)!
        tone.frameLength = frames
        for index in 0..<Int(frames) {
            tone.floatChannelData![0][index] = amplitude * sin(2 * .pi * 440 * Float(index) / Float(Voice.sampleRate))
        }
        try engine.start()
        player.play()
        player.scheduleBuffer(tone)
        let output = AVAudioPCMBuffer(pcmFormat: engine.manualRenderingFormat, frameCapacity: 4096)!
        var peak: Float = 0
        var rendered: AVAudioFrameCount = 0
        while rendered < frames {
            XCTAssertEqual(try engine.renderOffline(4096, to: output), .success)
            rendered += output.frameLength
            // Skip the limiter's settling at the start.
            guard rendered > 4096 else { continue }
            for index in 0..<Int(output.frameLength) { peak = max(peak, abs(output.floatChannelData![0][index])) }
        }
        engine.stop()
        return peak
    }

}

@MainActor
private final class Device {
    enum Failure: Error { case prepare, schedule }
    var failure: Failure?
    var prepares = 0
    var leadIns: [TimeInterval] = []
    var stops = 0
    var reconnections = 0
    var running = false
    var audio: [Data] = []
    var completions: [@Sendable () -> Void] = []
    var reports: [[RealtimePlaybackItem]] = []
    var playing: [RealtimePlaybackItem] = []
    lazy var player: RealtimePCMPlayer = {
        let player = RealtimePCMPlayer(
            prepare: { leadIn in
                if self.failure == .prepare { throw Failure.prepare }
                self.prepares += 1
                self.leadIns.append(leadIn)
                self.running = true
            },
            schedule: { data, completed in
                if self.failure == .schedule { throw Failure.schedule }
                self.audio.append(data)
                self.completions.append(completed)
            },
            stop: {
                self.stops += 1
                self.running = false
            },
            reconnect: { self.reconnections += 1 },
            isRunning: { self.running })
        player.onResult = { self.reports.append($0) }
        player.onPlaying = { self.playing.append($0) }
        return player
    }()
}

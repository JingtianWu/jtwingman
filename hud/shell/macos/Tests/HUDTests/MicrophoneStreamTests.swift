import Foundation
import os
import XCTest
@testable import HUD

/// Push to talk's microphone stream, fed generated audio; no real microphone is opened.
@MainActor
final class MicrophoneStreamTests: XCTestCase {
    private static let target = 24_000.0

    private final class Frames: Sendable {
        private let kept = OSAllocatedUnfairLock<[RealtimeTalkAudioFrame]>(initialState: [])
        var all: [RealtimeTalkAudioFrame] { kept.withLock { $0 } }
        var samples: [Double] { Self.samples(all) }
        func add(_ frame: RealtimeTalkAudioFrame) { kept.withLock { $0.append(frame) } }

        static func samples(_ frames: [RealtimeTalkAudioFrame]) -> [Double] {
            frames.flatMap { frame in
                frame.data.withUnsafeBytes { $0.bindMemory(to: Int16.self).map { Double($0) / 32768 } }
            }
        }
    }

    /// Stands in for the device: a thread writes blocks as an audio thread would.
    private final class StandInMicrophone: MicrophoneInput, @unchecked Sendable {
        let layout: MicrophoneLayout
        let failure: MicrophoneStreamError?
        private let running = OSAllocatedUnfairLock(initialState: false)
        private let done = DispatchGroup()
        private(set) var change: (@MainActor () -> Void)?
        private(set) var closes = 0
        private(set) weak var ring: MicrophoneSampleRing?

        init(_ layout: MicrophoneLayout, failure: MicrophoneStreamError? = nil) {
            self.layout = layout
            self.failure = failure
        }

        func start(into ring: MicrophoneSampleRing, onChange: @escaping @MainActor () -> Void) throws {
            if let failure { throw failure }
            self.ring = ring
            change = onChange
            running.withLock { $0 = true }
            done.enter()
            let count = layout.channels.count
            Thread { [self] in
                let block = [Float](repeating: 0.25, count: 512)
                while running.withLock({ $0 }) {
                    MicrophoneStreamTests.write(Array(repeating: block, count: count), to: ring)
                    usleep(500)
                }
                done.leave()
            }.start()
        }

        func close() {
            closes += 1
            running.withLock { $0 = false }
            done.wait()
        }
    }

    nonisolated private static func write(_ channels: [[Float]], to ring: MicrophoneSampleRing) {
        let pointers = channels.map { channel in
            let memory = UnsafeMutablePointer<Float>.allocate(capacity: channel.count)
            memory.initialize(from: channel, count: channel.count)
            return memory
        }
        pointers.withUnsafeBufferPointer { ring.write($0.baseAddress!, frames: channels[0].count) }
        pointers.forEach { $0.deallocate() }
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        for _ in 0..<500 where !condition() { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition(), what)
    }

    private func thrown(_ body: () throws -> Void) -> MicrophoneStreamError? {
        do { try body() } catch { return error as? MicrophoneStreamError }
        return nil
    }

    // MARK: - Conversion

    /// A tone in uneven blocks comes out whole: the right length, 10 ms frames, and no sample far
    /// from the pure tone, which a gap, a repeat or a click at a seam would leave.
    func testEveryRateAndChannelCountBecomesOneUnbrokenTone() throws {
        let hertz = 440.0
        let seconds = 3.0
        for rate in [8_000.0, 16_000, 24_000, 44_100, 48_000, 96_000] {
            for count in 1...8 {
                let chosen = MicrophoneLayout.channels(of: count, preferredPair: nil)
                let ring = MicrophoneSampleRing(channelCount: chosen.count, minimumFrames: 4096)
                let maker = try MicrophoneFrameMaker(ring: ring, sampleRate: rate, targetSampleRate: Self.target)
                let total = Int(rate * seconds)
                let blocks = [512, 117, 1024, 1, 480, 2000]
                var made: [RealtimeTalkAudioFrame] = []
                var at = 0
                var turn = 0
                while at < total {
                    let size = min(blocks[turn % blocks.count], total - at)
                    let block = (at..<at + size).map { Float(0.5 * sin(2 * .pi * hertz * Double($0) / rate)) }
                    Self.write(Array(repeating: block, count: chosen.count), to: ring)
                    try maker.drain { made.append($0) }
                    at += size
                    turn += 1
                }
                let name = "\(rate) Hz, \(count) channels"
                XCTAssertEqual(Set(made.map(\.data.count)), [480], name)
                let samples = Frames.samples(made)
                XCTAssertEqual(Double(samples.count), Self.target * seconds, accuracy: Self.target * 0.03, name)
                XCTAssertEqual(ring.lostFrames, 0, name)

                // The tone that fits best, then the furthest any sample is from it.
                let steady = Array(samples[1200..<(samples.count - 1200)])
                let step = 2 * Double.pi * hertz / Self.target
                var sine = 0.0, cosine = 0.0
                for (index, sample) in steady.enumerated() {
                    sine += sample * sin(step * Double(index))
                    cosine += sample * cos(step * Double(index))
                }
                sine *= 2 / Double(steady.count)
                cosine *= 2 / Double(steady.count)
                let worst = steady.enumerated().map { index, sample in
                    abs(sample - sine * sin(step * Double(index)) - cosine * cos(step * Double(index)))
                }.max() ?? 1
                XCTAssertEqual((sine * sine + cosine * cosine).squareRoot(), 0.5, accuracy: 0.01, name)
                XCTAssertLessThan(worst, 0.01, name)
                XCTAssertEqual(Double(made[made.count / 2].rms), 0.354, accuracy: 0.03, name)
            }
        }
    }

    func testAMinuteAt44100DoesNotDrift() throws {
        let ring = MicrophoneSampleRing(channelCount: 1, minimumFrames: 4096)
        let maker = try MicrophoneFrameMaker(ring: ring, sampleRate: 44_100, targetSampleRate: Self.target)
        let block = [[Float](repeating: 0.1, count: 441)]
        var samples = 0
        for _ in 0..<6000 {
            Self.write(block, to: ring)
            try maker.drain { samples += $0.data.count / 2 }
        }
        XCTAssertEqual(samples, 1_440_000, accuracy: 600)
    }

    func testTwoChannelsAreAveraged() {
        let ring = MicrophoneSampleRing(channelCount: 2, minimumFrames: 8)
        Self.write([[1, 0.5, 0], [0, 0.5, -1]], to: ring)
        XCTAssertEqual(read(ring, 8), [0.5, 0.5, -0.5])
    }

    func testChannelChoice() {
        typealias Case = (count: Int, pair: (UInt32, UInt32)?, chosen: [Int])
        let cases: [Case] = [
            (0, nil, []), (1, (1, 2), [0]), (2, (1, 2), [0, 1]), (8, (3, 4), [2, 3]), (8, nil, [0, 1]),
            (8, (9, 10), [0, 1]), (8, (0, 0), [0, 1]), (8, (5, 5), [4]),
        ]
        for item in cases {
            XCTAssertEqual(
                MicrophoneLayout.channels(of: item.count, preferredPair: item.pair), item.chosen, "\(item)")
        }
    }

    // MARK: - Ring

    private func read(_ ring: MicrophoneSampleRing, _ limit: Int) -> [Float] {
        var samples = [Float](repeating: 0, count: limit)
        let count = samples.withUnsafeMutableBufferPointer { ring.readMono(into: $0.baseAddress!, limit: limit) }
        return Array(samples.prefix(count))
    }

    func testTheRingKeepsOrderAcrossItsEnd() {
        let ring = MicrophoneSampleRing(channelCount: 1, minimumFrames: 8)
        var next: Float = 0
        var got: [Float] = []
        for _ in 0..<20 {
            Self.write([(0..<5).map { next + Float($0) }], to: ring)
            next += 5
            got += read(ring, 8)
        }
        XCTAssertEqual(got, (0..<100).map(Float.init))
        XCTAssertEqual(ring.lostFrames, 0)
    }

    func testAFullRingLeavesOutTheNewBlockAndGoesOn() {
        let ring = MicrophoneSampleRing(channelCount: 1, minimumFrames: 8)
        Self.write([[1, 2, 3, 4, 5, 6]], to: ring)
        Self.write([[7, 8, 9]], to: ring)
        XCTAssertEqual(ring.lostFrames, 3)
        XCTAssertEqual(read(ring, 8), [1, 2, 3, 4, 5, 6])
        Self.write([[10, 11, 12, 13, 14, 15, 16, 17]], to: ring)
        XCTAssertEqual(read(ring, 8), [10, 11, 12, 13, 14, 15, 16, 17])
    }

    func testTheRingHoldsBetweenTwoThreads() async {
        let ring = MicrophoneSampleRing(channelCount: 1, minimumFrames: 1024)
        let total = 200_000
        let writer = Thread {
            var next = 0
            while next < total {
                guard ring.capacity - ring.waitingFrames >= 100 else { usleep(50); continue }
                Self.write([(next..<next + 100).map(Float.init)], to: ring)
                next += 100
            }
        }
        writer.start()
        let wrong = await Task.detached {
            var expected = 0
            var wrong = 0
            let memory = UnsafeMutablePointer<Float>.allocate(capacity: 300)
            defer { memory.deallocate() }
            while expected < total {
                let count = ring.readMono(into: memory, limit: 300)
                for index in 0..<count where memory[index] != Float(expected + index) { wrong += 1 }
                expected += count
                if count == 0 { usleep(50) }
            }
            return wrong
        }.value
        XCTAssertEqual(wrong, 0)
        XCTAssertEqual(ring.lostFrames, 0)
    }

    // MARK: - Start and teardown

    private let stereo = MicrophoneLayout(sampleRate: 48_000, channels: [0, 1])

    func testNothingArrivesAfterTeardownAndItStartsAgain() async throws {
        var opened: [StandInMicrophone] = []
        let stream = MicrophoneStream(targetSampleRate: Self.target, isAllowed: { true }) { _ in
            opened.append(StandInMicrophone(self.stereo))
            return opened.last!
        }
        stream.teardown()
        for _ in 0..<20 {
            let frames = Frames()
            try stream.start(deviceID: 1) { frames.add($0) }
            try await waitUntil("audio arrives") { frames.all.count >= 5 }
            stream.teardown()
            let count = frames.all.count
            try await Task.sleep(nanoseconds: 5_000_000)
            XCTAssertEqual(frames.all.count, count)
            stream.teardown()
        }
        XCTAssertEqual(opened.map(\.closes), Array(repeating: 1, count: 20))
        // Nothing of an ended stream stays in memory.
        try await waitUntil("rings are freed") { opened.allSatisfy { $0.ring == nil } }
    }

    func testTeardownWaitsForTheFrameBeingHandedOut() async throws {
        let stream = MicrophoneStream(targetSampleRate: Self.target, isAllowed: { true }) { _ in
            StandInMicrophone(self.stereo)
        }
        let inside = OSAllocatedUnfairLock(initialState: (entered: 0, left: 0))
        try stream.start(deviceID: 1) { _ in
            inside.withLock { $0.entered += 1 }
            usleep(30_000)
            inside.withLock { $0.left += 1 }
        }
        try await waitUntil("a frame is being handed out") { inside.withLock { $0.entered > $0.left } }
        stream.teardown()
        let after = inside.withLock { $0 }
        XCTAssertEqual(after.entered, after.left)
        try await Task.sleep(nanoseconds: 60_000_000)
        XCTAssertEqual(inside.withLock { $0.entered }, after.entered)
    }

    func testStartingAgainReplacesTheRunningMicrophone() async throws {
        var opened: [StandInMicrophone] = []
        var devices: [UInt32] = []
        let stream = MicrophoneStream(targetSampleRate: Self.target, isAllowed: { true }) { device in
            devices.append(device)
            opened.append(StandInMicrophone(self.stereo))
            return opened.last!
        }
        var interruptions = 0
        stream.onInterrupted = { interruptions += 1 }
        let first = Frames(), second = Frames()
        try stream.start(deviceID: 7) { first.add($0) }
        try stream.start(deviceID: 8) { second.add($0) }
        let firstCount = first.all.count
        try await waitUntil("the second microphone is heard") { second.all.count >= 5 }
        XCTAssertEqual(first.all.count, firstCount)
        XCTAssertEqual(devices, [7, 8])
        XCTAssertEqual(opened.map(\.closes), [1, 0])
        // Only the running microphone's change counts.
        opened[0].change?()
        XCTAssertEqual(interruptions, 0)
        opened[1].change?()
        XCTAssertEqual(interruptions, 1)
        stream.teardown()
        opened[1].change?()
        XCTAssertEqual(interruptions, 1)
    }

    // MARK: - Errors

    func testErrors() {
        let refused = MicrophoneStream(targetSampleRate: Self.target, isAllowed: { false }) { _ in
            XCTFail("opened without permission")
            return StandInMicrophone(self.stereo)
        }
        XCTAssertEqual(thrown { try refused.start(deviceID: 1) { _ in } }, .permissionDenied)

        // The real unit, for a device that doesn't exist.
        let gone = MicrophoneStream(targetSampleRate: Self.target, isAllowed: { true })
        XCTAssertEqual(thrown { try gone.start(deviceID: 0) { _ in } }, .deviceNotAvailable)
        XCTAssertEqual(thrown { try gone.start(deviceID: 0xFFFF_FFF0) { _ in } }, .deviceNotAvailable)

        let failure = MicrophoneStreamError.unitFailed(step: "starting the input unit", status: -10875)
        for (layout, unitFailure, target, isExpected) in [
            (MicrophoneLayout(sampleRate: 0, channels: [0]), nil, Self.target, Self.isUnsupported),
            (MicrophoneLayout(sampleRate: 48_000, channels: []), nil, Self.target, Self.isUnsupported),
            (stereo, nil, 0, Self.isUnsupported),
            (stereo, failure, Self.target, { $0 == failure }),
        ] as [(MicrophoneLayout, MicrophoneStreamError?, Double, (MicrophoneStreamError?) -> Bool)] {
            let microphone = StandInMicrophone(layout, failure: unitFailure)
            let stream = MicrophoneStream(targetSampleRate: target, isAllowed: { true }) { _ in microphone }
            let error = thrown { try stream.start(deviceID: 1) { _ in } }
            XCTAssertTrue(isExpected(error), "\(String(describing: error))")
            XCTAssertGreaterThan(microphone.closes, 0)
        }
    }

    private static func isUnsupported(_ error: MicrophoneStreamError?) -> Bool {
        if case .unsupportedFormat = error { true } else { false }
    }
}

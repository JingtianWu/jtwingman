import AVFoundation
import Foundation

/// Turns the ring's samples into the voice frames JT uses: PCM16 mono at the target rate, 10 ms
/// each whatever the device's own block size. One converter runs through the whole stream, so
/// blocks join without a seam. Used by one thread at a time.
final class MicrophoneFrameMaker {
    private static let framesPerSecond = 100.0
    private static let inputFrames: AVAudioFrameCount = 2048

    private let ring: MicrophoneSampleRing
    private let converter: AVAudioConverter
    private let input: AVAudioPCMBuffer
    private let inputSamples: UnsafeMutablePointer<Float>
    private let output: AVAudioPCMBuffer
    private let outputSamples: UnsafeMutablePointer<Int16>
    private let bytesPerFrame: Int
    private var unsent = Data()

    init(ring: MicrophoneSampleRing, sampleRate: Double, targetSampleRate: Double) throws {
        guard sampleRate.isFinite, sampleRate > 0, targetSampleRate.isFinite, targetSampleRate >= Self.framesPerSecond,
              let inputFormat = AVAudioFormat(standardFormatWithSampleRate: sampleRate, channels: 1),
              let outputFormat = AVAudioFormat(
                  commonFormat: .pcmFormatInt16, sampleRate: targetSampleRate, channels: 1, interleaved: true),
              let converter = AVAudioConverter(from: inputFormat, to: outputFormat),
              let input = AVAudioPCMBuffer(pcmFormat: inputFormat, frameCapacity: Self.inputFrames),
              let inputSamples = input.floatChannelData?[0],
              let output = AVAudioPCMBuffer(
                  pcmFormat: outputFormat,
                  frameCapacity: AVAudioFrameCount(targetSampleRate / Self.framesPerSecond)),
              let outputSamples = output.int16ChannelData?[0]
        else {
            throw MicrophoneStreamError.unsupportedFormat("\(sampleRate) Hz to \(targetSampleRate) Hz")
        }
        converter.sampleRateConverterQuality = AVAudioQuality.high.rawValue
        self.ring = ring
        self.converter = converter
        self.input = input
        self.inputSamples = inputSamples
        self.output = output
        self.outputSamples = outputSamples
        bytesPerFrame = Int(output.frameCapacity) * MemoryLayout<Int16>.size
    }

    /// Converts everything that waits in the ring. What doesn't fill a frame stays for next time.
    func drain(_ deliver: (RealtimeTalkAudioFrame) -> Void) throws {
        while true {
            var problem: NSError?
            let status = converter.convert(to: output, error: &problem) { [ring, input, inputSamples] wanted, state in
                let limit = min(Int(wanted), Int(input.frameCapacity))
                let count = ring.readMono(into: inputSamples, limit: limit)
                input.frameLength = AVAudioFrameCount(count)
                state.pointee = count > 0 ? .haveData : .noDataNow
                return count > 0 ? input : nil
            }
            guard status != .error else {
                throw problem ?? MicrophoneStreamError.unsupportedFormat("conversion stopped")
            }
            unsent.append(
                UnsafeBufferPointer(start: outputSamples, count: Int(output.frameLength)))
            while unsent.count >= bytesPerFrame {
                let data = Data(unsent.prefix(bytesPerFrame))
                unsent = Data(unsent.dropFirst(bytesPerFrame))
                deliver(RealtimeTalkAudioFrame(
                    data: data,
                    timestampMs: ProcessInfo.processInfo.systemUptime * 1000,
                    rms: Float(TalkAudioLevel.pcm16RMS(data))))
            }
            guard status == .haveData else { return }
        }
    }
}

/// The thread that makes frames and hands them out, so the audio thread only copies.
final class MicrophoneFrameThread: @unchecked Sendable {
    private let ring: MicrophoneSampleRing
    private let finished = DispatchGroup()
    private let lock = NSLock()
    private var ended = false
    private var thread: Thread?

    init(ring: MicrophoneSampleRing, maker: MicrophoneFrameMaker, onAudio: @escaping @Sendable (RealtimeTalkAudioFrame) -> Void) {
        self.ring = ring
        finished.enter()
        // The thread alone uses the maker from here on.
        nonisolated(unsafe) let maker = maker
        let thread = Thread { [self] in
            run(maker, onAudio)
            finished.leave()
        }
        thread.name = "jt.microphone.frames"
        thread.qualityOfService = .userInteractive
        self.thread = thread
        thread.start()
    }

    /// Once this returns, no frame is being handed out and none will be.
    func stop() {
        lock.withLock { ended = true }
        ring.wake()
        // Called from the frame handler itself, waiting would never end; the loop stops after it.
        guard Thread.current !== thread else { return }
        finished.wait()
    }

    private var isEnded: Bool { lock.withLock { ended } }

    private func run(_ maker: MicrophoneFrameMaker, _ onAudio: @Sendable (RealtimeTalkAudioFrame) -> Void) {
        var reported = 0
        while true {
            ring.waitForArrival()
            guard !isEnded else { return }
            autoreleasepool {
                do {
                    try maker.drain { frame in
                        if !isEnded { onAudio(frame) }
                    }
                } catch {
                    log("microphone audio could not be converted: \(error.localizedDescription)")
                }
            }
            // Said again only once it has doubled, so a lasting fault doesn't fill the log.
            let faults = ring.lostFrames + ring.renderFailures
            if faults > reported * 2 {
                reported = faults
                log("microphone lost \(ring.lostFrames) samples; \(ring.renderFailures) reads failed")
            }
        }
    }
}

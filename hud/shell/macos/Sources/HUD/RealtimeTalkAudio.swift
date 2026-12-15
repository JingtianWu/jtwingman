import AVFoundation
import Foundation

struct RealtimeTalkAudioFrame: Sendable {
    let data: Data
    let timestampMs: Double
    let rms: Float
}

/// Averages the channels, then resamples with Apple's converter. Owned by one audio tap.
final class RealtimeTalkPCM16Converter: @unchecked Sendable {
    private var converter: AVAudioConverter?
    private var monoFormat: AVAudioFormat?
    private var targetFormat: AVAudioFormat?

    func encode(buffer: AVAudioPCMBuffer, targetSampleRate: Double) -> Data {
        let inputSampleRate = buffer.format.sampleRate
        guard let channelData = buffer.floatChannelData,
              buffer.frameLength > 0,
              inputSampleRate > 0,
              targetSampleRate > 0,
              self.prepare(inputSampleRate: inputSampleRate, targetSampleRate: targetSampleRate),
              let converter, let monoFormat, let targetFormat,
              let mono = AVAudioPCMBuffer(pcmFormat: monoFormat, frameCapacity: buffer.frameLength),
              let monoSamples = mono.floatChannelData?[0]
        else { return Data() }

        // With voice processing the input can carry several channels, and the converter cannot
        // mix channels that have no layout, so they are averaged into one first.
        let frameCount = Int(buffer.frameLength)
        let channelCount = max(1, Int(buffer.format.channelCount))
        mono.frameLength = buffer.frameLength
        for frame in 0..<frameCount {
            var mixed: Float = 0
            for channel in 0..<channelCount {
                mixed += channelData[channel][frame]
            }
            monoSamples[frame] = mixed / Float(channelCount)
        }

        let capacity = AVAudioFrameCount(Double(frameCount) * targetSampleRate / inputSampleRate) + 16
        guard let output = AVAudioPCMBuffer(pcmFormat: targetFormat, frameCapacity: capacity) else {
            return Data()
        }
        var consumed = false
        var conversionError: NSError?
        converter.convert(to: output, error: &conversionError) { _, status in
            if consumed {
                status.pointee = .noDataNow
                return nil
            }
            consumed = true
            status.pointee = .haveData
            return mono
        }
        guard conversionError == nil, output.frameLength > 0,
              let samples = output.int16ChannelData?[0]
        else { return Data() }
        return Data(bytes: samples, count: Int(output.frameLength) * MemoryLayout<Int16>.size)
    }

    private func prepare(inputSampleRate: Double, targetSampleRate: Double) -> Bool {
        if self.converter != nil,
           self.monoFormat?.sampleRate == inputSampleRate,
           self.targetFormat?.sampleRate == targetSampleRate
        {
            return true
        }
        guard let monoFormat = AVAudioFormat(
            standardFormatWithSampleRate: inputSampleRate, channels: 1),
            let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16, sampleRate: targetSampleRate, channels: 1,
                interleaved: true),
            let converter = AVAudioConverter(from: monoFormat, to: targetFormat)
        else { return false }
        self.monoFormat = monoFormat
        self.targetFormat = targetFormat
        self.converter = converter
        return true
    }
}

enum TalkAudioLevel {
    /// RMS of little-endian PCM16 mono bytes; 0 for empty or odd-length data.
    static func pcm16RMS(_ data: Data) -> Double {
        let sampleCount = data.count / 2
        guard sampleCount > 0 else { return 0 }
        var sum: Double = 0
        data.withUnsafeBytes { raw in
            let samples = raw.bindMemory(to: Int16.self)
            for index in 0..<sampleCount {
                let sample = Double(Int16(littleEndian: samples[index])) / Double(Int16.max)
                sum += sample * sample
            }
        }
        return (sum / Double(sampleCount)).squareRoot()
    }
}

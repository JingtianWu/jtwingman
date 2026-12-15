import AVFoundation
import CoreAudio
import Foundation

enum MicrophoneStreamError: LocalizedError, Equatable {
    case deviceNotAvailable
    case permissionDenied
    case unsupportedFormat(String)
    case unitFailed(step: String, status: OSStatus)

    var errorDescription: String? {
        switch self {
        case .deviceNotAvailable: String(localized: "The microphone is not available")
        case .permissionDenied: String(localized: "JT is not allowed to use the microphone")
        case let .unsupportedFormat(detail): String(localized: "The microphone's audio format is not supported (\(detail))")
        case let .unitFailed(step, status): String(localized: "The microphone could not start: \(step) failed (\(status))")
        }
    }
}

/// What a microphone delivers: its rate, and which of its channels JT listens to (from 0).
struct MicrophoneLayout: Equatable, Sendable {
    let sampleRate: Double
    let channels: [Int]

    /// The device's preferred stereo pair (numbered from 1) if it has both, otherwise its first two.
    static func channels(of count: Int, preferredPair: (UInt32, UInt32)?) -> [Int] {
        guard count > 1 else { return count == 1 ? [0] : [] }
        guard let (left, right) = preferredPair,
              (1...count).contains(Int(left)), (1...count).contains(Int(right))
        else { return [0, 1] }
        return left == right ? [Int(left) - 1] : [Int(left) - 1, Int(right) - 1]
    }
}

/// An opened microphone. `MicrophoneInputUnit` is the real one; tests stand in their own.
protocol MicrophoneInput: AnyObject {
    var layout: MicrophoneLayout { get }
    /// Runs the microphone, writing its chosen channels to `ring` from the audio thread.
    /// `onChange` is called on the main queue when the opened layout no longer holds.
    func start(into ring: MicrophoneSampleRing, onChange: @escaping @MainActor () -> Void) throws
    /// Stops for good: nothing writes to the ring once this returns. Safe to repeat.
    func close()
}

/// One chosen microphone as a stream of voice frames, until `teardown`.
@MainActor
final class MicrophoneStream {
    private static let ringSeconds = 2.0

    private let targetSampleRate: Double
    private let isAllowed: () -> Bool
    private let open: (AudioDeviceID) throws -> MicrophoneInput
    private var input: MicrophoneInput?
    private var frames: MicrophoneFrameThread?
    /// The microphone changed its rate or channels, or went away: start again to go on.
    var onInterrupted: (@MainActor () -> Void)?

    init(
        targetSampleRate: Double,
        isAllowed: @escaping () -> Bool = { AVCaptureDevice.authorizationStatus(for: .audio) == .authorized },
        open: @escaping (AudioDeviceID) throws -> MicrophoneInput = { try MicrophoneInputUnit(deviceID: $0) })
    {
        self.targetSampleRate = targetSampleRate
        self.isAllowed = isAllowed
        self.open = open
    }

    deinit {
        input?.close()
        frames?.stop()
    }

    /// `onAudio` runs on the stream's own thread and must not wait for the main thread. A stream
    /// that already runs is replaced.
    func start(deviceID: AudioDeviceID, onAudio: @escaping @Sendable (RealtimeTalkAudioFrame) -> Void) throws {
        teardown()
        guard isAllowed() else { throw MicrophoneStreamError.permissionDenied }
        let input = try open(deviceID)
        do {
            let layout = input.layout
            guard !layout.channels.isEmpty, layout.sampleRate.isFinite, layout.sampleRate > 0 else {
                throw MicrophoneStreamError.unsupportedFormat("\(layout.channels.count) channels, \(layout.sampleRate) Hz")
            }
            let ring = MicrophoneSampleRing(
                channelCount: layout.channels.count,
                minimumFrames: Int(layout.sampleRate * Self.ringSeconds))
            let maker = try MicrophoneFrameMaker(
                ring: ring, sampleRate: layout.sampleRate, targetSampleRate: targetSampleRate)
            frames = MicrophoneFrameThread(ring: ring, maker: maker, onAudio: onAudio)
            self.input = input
            try input.start(into: ring) { [weak self, weak input] in
                guard let self, let input, self.input === input else { return }
                self.onInterrupted?()
            }
        } catch {
            input.close()
            teardown()
            throw error
        }
    }

    /// No frame is delivered once this returns.
    func teardown() {
        input?.close()
        input = nil
        frames?.stop()
        frames = nil
    }
}

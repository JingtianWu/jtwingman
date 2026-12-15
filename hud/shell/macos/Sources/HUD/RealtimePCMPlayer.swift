import AVFoundation

struct RealtimeAudioPosition: Codable, Equatable, Hashable {
    let replyId: String
    let itemId: String
    let part: Int
}

struct RealtimePlaybackItem: Encodable, Equatable {
    /// `playing` reports an item's first played frames as they play; its result follows.
    enum Outcome: String, Encodable { case playing, completed, interrupted, failed }
    let position: RealtimeAudioPosition
    let playedFrames: Int
    let outcome: Outcome
}

/// How much of an item's audio has played, and how much there is.
struct RealtimePlaybackProgress: Equatable {
    let position: RealtimeAudioPosition
    let playedFrames: Int
    let receivedFrames: Int
    /// All of the item's audio has arrived, so `receivedFrames` is its length.
    let allReceived: Bool
}

/// Owns output parts from announcement through drain or cancellation. Device completion
/// measures progress; it never limits admission of the next buffer.
@MainActor
final class RealtimePCMPlayer {
    private struct Part {
        let position: RealtimeAudioPosition
        var pending = Data()
        var finished = false
        var playedFrames = 0
        var receivedFrames = 0
        var buffers: Set<UInt64> = []
    }

    private let prepare: (TimeInterval) throws -> Void
    private let schedule: (Data, @escaping @Sendable () -> Void) throws -> Void
    private let stopDevice: () -> Void
    private let reconnect: () -> Void
    private let isRunning: () -> Bool
    private var observer: NSObjectProtocol?
    private var generation: UInt64 = 0
    private var nextBuffer: UInt64 = 0
    private var parts: [Part] = []
    private var cancelledResponses: Set<String> = []
    private var prepared = false
    private(set) var active = false {
        didSet { if active != oldValue { onActivity?(active) } }
    }
    var onActivity: ((Bool) -> Void)?
    var onResult: (([RealtimePlaybackItem]) -> Void)?
    /// The first frames of an item have played: the user has started to hear the reply.
    var onPlaying: ((RealtimePlaybackItem) -> Void)?
    /// More of an item has played, as each of its buffers ends.
    var onProgress: ((RealtimePlaybackProgress) -> Void)?
    /// Playback was stopped, by the user or a failure, whether or not anything was playing.
    var onStopped: (() -> Void)?
    /// What drawing sounds like, on the engine that plays JT's voice.
    private(set) var drawingSounds: DrawingSounds?
    /// Seconds to wait before a reply's first audio plays, read when playback starts: other
    /// audio is still being lowered.
    var leadIn: () -> TimeInterval = { 0 }

    /// JT's speech rises by `gainDecibels` through Apple's peak limiter, which holds peaks at
    /// full scale; the mixer then trims `trimDecibels`, so peaks stay just below it.
    nonisolated static let gainDecibels: Float = 6
    static let trimDecibels: Float = -1

    /// Attaches JT's output chain, player to limiter to the main mixer, and returns how to
    /// connect it; connecting again restores it after the engine is reconfigured.
    static func attachOutput(
        _ player: AVAudioPlayerNode, to engine: AVAudioEngine, format: AVAudioFormat
    ) -> () -> Void {
        let limiter = AVAudioUnitEffect(audioComponentDescription: AudioComponentDescription(
            componentType: kAudioUnitType_Effect,
            componentSubType: kAudioUnitSubType_PeakLimiter,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0))
        engine.attach(player)
        engine.attach(limiter)
        let status = AudioUnitSetParameter(
            limiter.audioUnit, kLimiterParam_PreGain, kAudioUnitScope_Global, 0, gainDecibels, 0)
        if status != noErr { log("playback gain could not be set: \(status)") }
        engine.mainMixerNode.outputVolume = pow(10, trimDecibels / 20)
        let connect = {
            engine.connect(player, to: limiter, format: format)
            engine.connect(limiter, to: engine.mainMixerNode, format: format)
        }
        connect()
        return connect
    }

    convenience init() {
        let engine = AVAudioEngine()
        let player = AVAudioPlayerNode()
        let format = AVAudioFormat(standardFormatWithSampleRate: Voice.sampleRate, channels: 1)!
        let connectVoice = Self.attachOutput(player, to: engine, format: format)
        let sounds = DrawingSounds()
        sounds.attach(to: engine)
        self.init(
            prepare: { leadIn in
                try engine.start()
                if leadIn > 0 {
                    player.play(at: AVAudioTime(
                        hostTime: mach_absolute_time() + AVAudioTime.hostTime(forSeconds: leadIn)))
                } else {
                    player.play()
                }
                sounds.voiceStarted()
            },
            schedule: { data, completed in
                let frames = AVAudioFrameCount(data.count / MemoryLayout<Int16>.size)
                guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames),
                      let samples = buffer.floatChannelData?[0]
                else { throw PlaybackError.bufferUnavailable }
                buffer.frameLength = frames
                data.withUnsafeBytes { raw in
                    let source = raw.bindMemory(to: Int16.self)
                    for index in 0..<Int(frames) {
                        samples[index] = Float(Int16(littleEndian: source[index])) / Float(Int16.max)
                    }
                }
                player.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { _ in completed() }
            },
            stop: {
                player.stop()
                sounds.voiceStopped()
                engine.stop()
            },
            reconnect: {
                connectVoice()
                sounds.connect()
            },
            isRunning: { engine.isRunning })
        drawingSounds = sounds
        observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.deviceChanged() } }
    }

    init(
        prepare: @escaping (TimeInterval) throws -> Void,
        schedule: @escaping (Data, @escaping @Sendable () -> Void) throws -> Void,
        stop: @escaping () -> Void,
        reconnect: @escaping () -> Void,
        isRunning: @escaping () -> Bool
    ) {
        self.prepare = prepare
        self.schedule = schedule
        stopDevice = stop
        self.reconnect = reconnect
        self.isRunning = isRunning
    }

    deinit { observer.map(NotificationCenter.default.removeObserver) }

    func beginSession() {
        interrupt()
        cancelledResponses.removeAll()
    }

    func started(_ position: RealtimeAudioPosition) {
        guard !cancelledResponses.contains(position.replyId),
              !parts.contains(where: { $0.position == position }) else { return }
        parts.append(Part(position: position))
    }

    func append(_ data: Data, at position: RealtimeAudioPosition) {
        guard !cancelledResponses.contains(position.replyId) else { return }
        started(position)
        guard let index = parts.firstIndex(where: { $0.position == position }) else { return }
        guard !parts[index].finished else { return }
        guard data.count.isMultiple(of: MemoryLayout<Int16>.size) else {
            finish(.failed)
            return
        }
        parts[index].pending.append(data)
        parts[index].receivedFrames += data.count / MemoryLayout<Int16>.size
        scheduleReadyParts()
    }

    func audioDone(_ position: RealtimeAudioPosition) {
        guard let index = parts.firstIndex(where: { $0.position == position }) else { return }
        parts[index].finished = true
        // Its audio may have played out already, before its end was known.
        if parts[index].playedFrames > 0 { reportProgress(parts[index]) }
        scheduleReadyParts()
        completeDrainedParts()
    }

    func responseCancelled(_ replyId: String) {
        cancelledResponses.insert(replyId)
        if parts.contains(where: { $0.position.replyId == replyId }) { interrupt() }
    }

    func interrupt() { finish(.interrupted) }

    func deviceChanged() {
        interrupt()
        reconnect()
    }

    private func scheduleReadyParts() {
        let frameBytes = 480 * MemoryLayout<Int16>.size
        for index in parts.indices {
            while parts[index].pending.count >= frameBytes ||
                (parts[index].finished && !parts[index].pending.isEmpty)
            {
                let count = min(frameBytes, parts[index].pending.count)
                let data = Data(parts[index].pending.prefix(count))
                parts[index].pending.removeFirst(count)
                let position = parts[index].position
                nextBuffer &+= 1
                let buffer = nextBuffer
                let generation = generation
                parts[index].buffers.insert(buffer)
                do {
                    if !prepared {
                        try prepare(leadIn())
                        prepared = true
                    }
                    try schedule(data) { [weak self] in
                        Task { @MainActor [weak self] in
                            self?.completed(buffer, position: position, frames: count / 2, generation: generation)
                        }
                    }
                    active = true
                } catch {
                    finish(.failed)
                    return
                }
            }
            if !parts[index].finished { break }
        }
    }

    private func completed(_ buffer: UInt64, position: RealtimeAudioPosition, frames: Int, generation: UInt64) {
        // Reconfiguration stops the engine and flushes queued buffers before its notification
        // arrives, so a stopped engine means the buffer was discarded. The engine is queried
        // here, never on the completion queue, where it can deadlock player.stop().
        guard generation == self.generation, isRunning(),
              let index = parts.firstIndex(where: { $0.position == position }),
              parts[index].buffers.remove(buffer) != nil else { return }
        let firstFrames = parts[index].playedFrames == 0 && frames > 0
        parts[index].playedFrames += frames
        if firstFrames {
            onPlaying?(RealtimePlaybackItem(position: position, playedFrames: parts[index].playedFrames, outcome: .playing))
        }
        reportProgress(parts[index])
        active = parts.contains { !$0.buffers.isEmpty }
        completeDrainedParts()
    }

    private func reportProgress(_ part: Part) {
        onProgress?(RealtimePlaybackProgress(
            position: part.position, playedFrames: part.playedFrames,
            receivedFrames: part.receivedFrames, allReceived: part.finished))
    }

    private func completeDrainedParts() {
        let drained = parts.filter { $0.finished && $0.pending.isEmpty && $0.buffers.isEmpty }
        guard !drained.isEmpty else { return }
        let positions = Set(drained.map(\.position))
        parts.removeAll { positions.contains($0.position) }
        if parts.isEmpty {
            generation &+= 1
            prepared = false
            stopDevice()
            active = false
        }
        onResult?(drained.map { RealtimePlaybackItem(position: $0.position, playedFrames: $0.playedFrames, outcome: .completed) })
    }

    private func finish(_ outcome: RealtimePlaybackItem.Outcome) {
        let stopped = parts
        generation &+= 1
        cancelledResponses.formUnion(stopped.map { $0.position.replyId })
        parts.removeAll()
        prepared = false
        stopDevice()
        active = false
        onStopped?()
        if !stopped.isEmpty {
            onResult?(stopped.map { RealtimePlaybackItem(position: $0.position, playedFrames: $0.playedFrames, outcome: outcome) })
        }
    }

    private enum PlaybackError: Error { case bufferUnavailable }
}

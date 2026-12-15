import AVFoundation

/// What drawing makes to be heard in one moment.
struct DrawingCue: Equatable {
    /// How hard the pen moves over the board, 0 to 1.
    var pen: Float = 0
    /// Parts of a model that came into place, each by its size beside the whole, 0 to 1.
    var landings: [Float] = []
}

/// The quiet sounds of JT drawing: a pen on paper, and a soft knock when a part of a model lands.
/// They are made here, from noise and a few fading tones.
///
/// They play on the engine that plays JT's voice and only while it speaks. So they leave the Mac as
/// part of JT's own speech: always listening cancels or ignores them with it, JT never lowers them
/// as other audio, and stopping JT's voice stops them in the same moment.
@MainActor
final class DrawingSounds {
    static let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1)!
    /// The most knocks that sound at once, and the least time between two.
    private static let voices = 4
    nonisolated static let spacing = 0.07

    private let pen = AVAudioPlayerNode()
    private let knocks = (0..<voices).map { _ in AVAudioPlayerNode() }
    private let mixer = AVAudioMixerNode()
    private weak var engine: AVAudioEngine?
    private lazy var paper = Self.buffer(DrawingTone.paper(rate: Self.format.sampleRate))
    private lazy var knockTones = DrawingTone.pitches.indices.map { Self.buffer(DrawingTone.knock($0, rate: Self.format.sampleRate)) }
    private var player = DrawingSoundPlayer()
    private var nextKnock = 0
    private var speaking = false

    /// The user's setting.
    var isOn = true {
        didSet { if !isOn { quiet() } }
    }

    func attach(to engine: AVAudioEngine) {
        self.engine = engine
        ([pen, mixer] + knocks).forEach(engine.attach)
        connect()
    }

    /// Joins the engine again after the output device changed.
    func connect() {
        guard let engine else { return }
        for node in [pen] + knocks { engine.connect(node, to: mixer, format: Self.format) }
        engine.connect(mixer, to: engine.mainMixerNode, format: Self.format)
    }

    /// JT's voice starts: the engine runs.
    func voiceStarted() {
        guard engine?.isRunning == true else { return }
        speaking = true
        pen.volume = 0
        if isOn, let paper {
            pen.scheduleBuffer(paper, at: nil, options: .loops)
            pen.play()
        }
    }

    /// JT's voice ended or was stopped, just before the engine stops.
    func voiceStopped() {
        speaking = false
        player = DrawingSoundPlayer()
        ([pen] + knocks).forEach { $0.stop() }
    }

    /// Sounds what is drawn now; called for every picture.
    func play(_ cue: DrawingCue, at now: TimeInterval) {
        guard speaking, isOn, engine?.isRunning == true else { return }
        if !pen.isPlaying, let paper {
            pen.scheduleBuffer(paper, at: nil, options: .loops)
            pen.play()
        }
        let sound = player.next(cue, at: now)
        pen.volume = sound.pen
        for knock in sound.knocks {
            guard let tone = knockTones[knock.pitch] else { continue }
            // Each in turn, so the one a new knock takes over has all but faded.
            let node = knocks[nextKnock]
            nextKnock = (nextKnock + 1) % knocks.count
            node.volume = knock.level
            node.scheduleBuffer(tone, at: nil, options: .interrupts)
            if !node.isPlaying { node.play() }
        }
    }

    /// Nothing is being drawn.
    func quiet() {
        pen.volume = 0
        player.rest()
    }

    private static func buffer(_ samples: [Float]) -> AVAudioPCMBuffer? {
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples.count)),
              let data = buffer.floatChannelData?[0]
        else { return nil }
        buffer.frameLength = buffer.frameCapacity
        for (index, sample) in samples.enumerated() { data[index] = sample }
        return buffer
    }
}

/// Turns what is drawn into how loud the pen is and which knocks sound, never twice the same way.
struct DrawingSoundPlayer {
    struct Knock: Equatable {
        let pitch: Int
        let level: Float
    }

    private var random = SketchRandom(seed: 41)
    private var pen: Float = 0
    /// How hard this stroke is drawn, different for each.
    private var touch: Float = 1
    private var lastKnock: TimeInterval?
    private var lastPitch = -1

    mutating func next(_ cue: DrawingCue, at now: TimeInterval) -> (pen: Float, knocks: [Knock]) {
        if cue.pen > 0, pen < 0.02 { touch = 0.82 + 0.18 * Float(random.next()) }
        let goal = cue.pen * touch
        // The pen comes down quickly and lifts a little slower.
        pen += (goal - pen) * (goal > pen ? 0.4 : 0.25)
        if pen < 0.004, goal == 0 { pen = 0 }
        var knocks: [Knock] = []
        if let size = cue.landings.max(), lastKnock.map({ now - $0 >= DrawingSounds.spacing }) ?? true {
            // Larger parts land lower; the same pitch never comes twice in a row.
            let count = DrawingTone.pitches.count
            var pitch = Int((1 - min(1, max(0, size))) * Float(count - 1) + 0.5 + 0.7 * Float(random.next()))
            pitch = min(count - 1, max(0, pitch))
            if pitch == lastPitch { pitch = pitch == 0 ? 1 : pitch - 1 }
            lastPitch = pitch
            lastKnock = now
            knocks.append(Knock(pitch: pitch, level: 0.78 + 0.22 * Float(random.next())))
        }
        return (pen, knocks)
    }

    mutating func rest() { pen = 0 }
}

/// The sounds themselves, as samples from -1 to 1. JT's speech averages near 0.1; these stay far
/// under it.
enum DrawingTone {
    /// The lowest tone of each knock, from large parts to small.
    static let pitches: [Double] = [294, 349, 392, 466, 523, 622, 698]
    private static let paperLevel: Float = 0.014
    private static let knockPeak: Float = 0.07

    /// Several seconds of a soft pen on paper, which joins up with itself.
    static func paper(rate: Double) -> [Float] {
        var random = SketchRandom(seed: 7)
        let length = Int(rate * 7), join = Int(rate * 0.4)
        var body = Band(low: 650, high: 2600, rate: rate), air = Band(low: 2200, high: 5200, rate: rate)
        // The paper's grain: the pen's pressure wanders, quickly and slowly.
        var fast = Band(low: 3, high: 22, rate: rate), slow = Band(low: 0.3, high: 2, rate: rate)
        var samples = (0..<(length + join)).map { _ -> Float in
            let noise = Float(random.next())
            let grain = 1 + 5 * fast.next(Float(random.next())) + 9 * slow.next(Float(random.next()))
            return (body.next(noise) + 0.35 * air.next(noise)) * min(1.8, max(0.25, grain))
        }
        for index in 0..<join {
            let share = Float(index) / Float(join)
            samples[index] = samples[index] * share.squareRoot() + samples[length + index] * (1 - share).squareRoot()
        }
        samples.removeLast(join)
        let loud = (samples.reduce(0) { $0 + $1 * $1 } / Float(samples.count)).squareRoot()
        return samples.map { $0 / max(loud, 1e-9) * paperLevel }
    }

    /// A felt-soft knock: a few tones of a small bar, the higher ones gone first.
    static func knock(_ index: Int, rate: Double) -> [Float] {
        var random = SketchRandom(seed: UInt64(100 + index))
        let tone = pitches[index]
        let parts: [(ratio: Double, level: Double, fade: Double)] = [
            (1, 1, 0.075), (2.01, 0.3, 0.05), (2.76, 0.2, 0.03), (5.4, 0.05, 0.012),
        ]
        var felt = Band(low: 90, high: 700, rate: rate)
        let samples = (0..<Int(rate * 0.34)).map { index -> Float in
            let time = Double(index) / rate
            // A round start, never a tick.
            let start = time < 0.004 ? 0.5 - 0.5 * cos(.pi * time / 0.004) : 1
            let ring = parts.reduce(0) { $0 + $1.level * exp(-time / $1.fade) * sin(2 * .pi * tone * $1.ratio * time) }
            let thud = Double(felt.next(Float(random.next()))) * 2.2 * exp(-time / 0.012)
            return Float((ring + thud) * start)
        }
        let peak = samples.map(abs).max() ?? 1
        return samples.map { $0 / max(peak, 1e-9) * knockPeak }
    }

    /// Keeps what is between two frequencies, with gentle sides.
    private struct Band {
        private let up: Float
        private let down: Float
        private var low: (Float, Float) = (0, 0)
        private var base: (Float, Float) = (0, 0)

        init(low: Double, high: Double, rate: Double) {
            up = Float(1 - exp(-2 * .pi * high / rate))
            down = Float(1 - exp(-2 * .pi * low / rate))
        }

        mutating func next(_ sample: Float) -> Float {
            low.0 += (sample - low.0) * up
            low.1 += (low.0 - low.1) * up
            base.0 += (low.1 - base.0) * down
            base.1 += (low.1 - base.0 - base.1) * down
            return low.1 - base.0 - base.1
        }
    }
}

/// The same sounds laid under recorded speech, for a drawing written as pictures.
struct DrawingSoundtrack {
    private var player = DrawingSoundPlayer()
    private var samples: [Float] = []
    private let paper: [Float]
    private let knocks: [[Float]]
    private let rate: Double

    init(rate: Double) {
        self.rate = rate
        paper = DrawingTone.paper(rate: rate)
        knocks = DrawingTone.pitches.indices.map { DrawingTone.knock($0, rate: rate) }
    }

    /// The next `seconds`, with what is drawn in them.
    mutating func add(_ cue: DrawingCue, frames: Int, at now: TimeInterval) {
        let start = Int((now * rate).rounded()), before = samples.isEmpty ? 0 : level
        let sound = player.next(cue, at: now)
        level = sound.pen
        reserve(start + frames)
        for frame in 0..<frames {
            let share = Float(frame) / Float(frames)
            samples[start + frame] += paper[(start + frame) % paper.count] * (before + (sound.pen - before) * share)
        }
        for knock in sound.knocks {
            let tone = knocks[knock.pitch]
            reserve(start + tone.count)
            for (index, sample) in tone.enumerated() { samples[start + index] += sample * knock.level }
        }
    }

    private var level: Float = 0

    private mutating func reserve(_ count: Int) {
        if samples.count < count { samples += [Float](repeating: 0, count: count - samples.count) }
    }

    /// PCM16 speech with the sounds under it, as loud beside it as they are beside JT's voice,
    /// which its player raises.
    func under(_ speech: Data) -> Data {
        let gain = pow(10, -RealtimePCMPlayer.gainDecibels / 20)
        var mixed = speech
        mixed.withUnsafeMutableBytes { raw in
            let voice = raw.bindMemory(to: Int16.self)
            for index in 0..<min(voice.count, samples.count) {
                let sum = Float(Int16(littleEndian: voice[index])) + samples[index] * gain * Float(Int16.max)
                voice[index] = Int16(max(-32768, min(32767, sum))).littleEndian
            }
        }
        return mixed
    }
}

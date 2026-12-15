import AppKit
import WebKit

/// Plays scripted speech without a backend, a model or the microphone: `HUD --sketch-demo
/// beats.json`. The Mac's own `say` speaks each sentence, and its audio goes through JT's player,
/// drawing and captions as a voice reply's does. A sentence is a sketch's beat, or only speech:
/// `{"text": "…"}`, with `voice` for another of the Mac's voices, `whole` for words that arrive
/// after all of their audio, as Qwen's answers from slow thinking do, and `interruptAfter` for the
/// seconds after which the user stops JT.
///
/// `--silent` plays it without the voice, only the sounds of drawing, and `--hud folder` opens the HUD's panels with the built page
/// in that folder. With `--frames folder` nothing is shown or played: the sketch is written as
/// pictures, 30 for each second, beside the speech and the sounds of drawing as `voice.wav`.
@MainActor
enum SketchDemo {
    nonisolated static let flag = "--sketch-demo"

    private struct Line: Decodable {
        let beat: SketchBeat?
        let text: String
        let voice: String?
        let whole: Bool
        let interruptAfter: Double?

        private enum Keys: String, CodingKey { case sketchId, text, voice, whole, interruptAfter }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: Keys.self)
            beat = values.contains(.sketchId) ? try SketchBeat(from: decoder) : nil
            text = try values.decode(String.self, forKey: .text)
            voice = try values.decodeIfPresent(String.self, forKey: .voice)
            whole = try values.decodeIfPresent(Bool.self, forKey: .whole) ?? false
            interruptAfter = try values.decodeIfPresent(Double.self, forKey: .interruptAfter)
        }
    }

    private struct Sentence {
        let line: Line
        let position: RealtimeAudioPosition
        let audio: Data
        var frames: Int { audio.count / 2 }
    }

    static func run(_ arguments: [String]) throws {
        guard let file = arguments.first else { throw Problem.usage }
        let lines = try JSONDecoder().decode([Line].self, from: Data(contentsOf: URL(fileURLWithPath: file)))
        let sentences = try lines.enumerated().map { index, line in
            let reply = line.beat?.replyId ?? "line_\(index)"
            return Sentence(
                line: line, position: RealtimeAudioPosition(replyId: reply, itemId: reply, part: 0),
                audio: try speak(line.text, voice: line.voice))
        }
        func folder(_ flag: String) throws -> URL? {
            guard let index = arguments.firstIndex(of: flag) else { return nil }
            guard index + 1 < arguments.count else { throw Problem.usage }
            return URL(fileURLWithPath: arguments[index + 1], isDirectory: true)
        }
        if let frames = try folder("--frames") {
            try write(sentences, to: frames)
        } else {
            play(sentences, silent: arguments.contains("--silent"), hud: try folder("--hud"))
        }
    }

    private static func play(_ sentences: [Sentence], silent: Bool, hud page: URL?) {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let overlay = SketchOverlay()
        let captions = CaptionOverlay(isOn: true)
        let player = RealtimePCMPlayer()
        let ready = PageReady()
        let hud = page.map { page in
            HudController(
                page: HudPageFiles.page, pageRoot: page,
                attachmentsRoot: FileManager.default.temporaryDirectory, messageHandler: ready)
        }
        ready.then = {
            hud?.pageReady()
            hud?.openWherePointerIs()
        }
        overlay.sounds = player.drawingSounds
        overlay.freeArea = { hud?.freeArea(on: $0) ?? $0.visibleFrame }
        captions.occupied = { screen, answer in
            let board = overlay.boardFrame.map { [$0] } ?? []
            guard let hud else { return answer(board) }
            hud.occupied(on: screen) { answer($0 + board) }
        }
        player.onProgress = { progress in
            overlay.played(progress)
            captions.played(progress)
            let line = sentences.first { $0.position == progress.position }?.line
            if let stop = line?.interruptAfter, Double(progress.playedFrames) >= stop * Voice.sampleRate {
                player.interrupt()
            }
        }
        player.onStopped = {
            overlay.stop()
            captions.stop()
        }
        func send(_ sentences: ArraySlice<Sentence>) {
            // All at once, as a provider sends audio faster than it plays.
            for (index, sentence) in zip(sentences.indices, sentences) {
                func say() {
                    captions.receive("transcript", ["role": "assistant", "text": sentence.line.text, "final": true])
                }
                if let beat = sentence.line.beat { overlay.add(beat) }
                player.started(sentence.position)
                captions.audioStarted(sentence.position)
                if !sentence.line.whole { say() }
                captions.audio(sentence.audio, at: sentence.position)
                player.append(silent ? Data(count: sentence.audio.count) : sentence.audio, at: sentence.position)
                player.audioDone(sentence.position)
                if sentence.line.whole { say() }
                captions.receive("replyDone", ["replyId": sentence.position.replyId])
                guard let stop = sentence.line.interruptAfter else { continue }
                // JT answers again a little after it was stopped.
                let rest = sentences[(index + 1)...]
                let before = sentences[..<index].reduce(0) { $0 + Double($1.frames) } / Voice.sampleRate
                Timer.scheduledTimer(withTimeInterval: before + stop + 2, repeats: false) { _ in
                    MainActor.assumeIsolated { send(rest) }
                }
                return
            }
            Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in
                MainActor.assumeIsolated {
                    if !player.active, !overlay.isShown, captions.text == nil { app.terminate(nil) }
                }
            }
        }
        Timer.scheduledTimer(withTimeInterval: page == nil ? 0 : 2, repeats: false) { _ in
            MainActor.assumeIsolated { send(sentences[...]) }
        }
        app.run()
    }

    /// Opens the panels once the page has loaded; there is no backend to answer anything else.
    private final class PageReady: NSObject, WKScriptMessageHandler {
        var then: () -> Void = {}

        func userContentController(_: WKUserContentController, didReceive message: WKScriptMessage) {
            if message.name == "hudReady" { then() }
        }
    }

    private static func write(_ sentences: [Sentence], to folder: URL) throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var timeline = SketchTimeline()
        sentences.compactMap(\.line.beat).forEach { timeline.add($0) }
        let board = SketchBoard()
        board.solids.follow(timeline)
        let width: CGFloat = 1180, scale: CGFloat = 1.5
        let bounds = CGRect(x: 0, y: 0, width: width, height: SketchBoard.height(forWidth: width).rounded())
        let step = Int(Voice.sampleRate) / 30
        var picture = 0
        var sounds = DrawingSoundtrack(rate: Voice.sampleRate)
        for sentence in sentences {
            for played in stride(from: step, through: sentence.frames + step - 1, by: step) {
                let now = Double(picture) / 30
                timeline.played(
                    RealtimePlaybackProgress(
                        position: sentence.position, playedFrames: min(played, sentence.frames),
                        receivedFrames: sentence.frames, allReceived: true),
                    at: now)
                try autoreleasepool {
                    guard let canvas = SketchBoard.canvas(bounds.size, scale: scale) else { throw Problem.picture }
                    board.update(timeline, at: now)
                    sounds.add(board.cue, frames: step, at: now)
                    board.draw(timeline, at: now, in: canvas, bounds: bounds, scale: scale)
                    guard let image = canvas.makeImage(),
                          let data = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
                    else { throw Problem.picture }
                    try data.write(to: folder.appendingPathComponent(String(format: "%05d.png", picture)))
                }
                picture += 1
            }
        }
        let speech = sentences.reduce(Data()) { all, sentence in
            // Each sentence lasts a whole number of pictures.
            all + sentence.audio + Data(count: (step - sentence.frames % step) % step * 2)
        }
        try wav(sounds.under(speech)).write(to: folder.appendingPathComponent("voice.wav"))
        print("\(picture) pictures in \(folder.path)")
    }

    /// `text` as one of the Mac's own voices says it, 24 kHz mono PCM16.
    private static func speak(_ text: String, voice: String?) throws -> Data {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("jt-sketch-\(UUID().uuidString).wav")
        defer { try? FileManager.default.removeItem(at: file) }
        let say = Process()
        say.executableURL = URL(fileURLWithPath: "/usr/bin/say")
        say.arguments = (voice.map { ["-v", $0] } ?? []) + ["-o", file.path, "--data-format=LEI16@24000", "--", text]
        try say.run()
        say.waitUntilExit()
        let wave = try Data(contentsOf: file)
        guard say.terminationStatus == 0, let tag = wave.range(of: Data("data".utf8)), wave.count > tag.upperBound + 4
        else { throw Problem.speech }
        let audio = wave.subdata(in: tag.upperBound + 4..<wave.count)
        return audio.prefix(audio.count / 2 * 2)
    }

    private static func wav(_ audio: Data) -> Data {
        func bytes<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
        let rate = UInt32(Voice.sampleRate)
        var file = Data("RIFF".utf8)
        file += bytes(UInt32(36 + audio.count))
        file += Data("WAVEfmt ".utf8)
        file += bytes(UInt32(16))
        // PCM, one channel.
        file += bytes(UInt16(1))
        file += bytes(UInt16(1))
        file += bytes(rate)
        file += bytes(rate * 2)
        file += bytes(UInt16(2))
        file += bytes(UInt16(16))
        file += Data("data".utf8)
        file += bytes(UInt32(audio.count))
        return file + audio
    }

    private enum Problem: LocalizedError {
        case usage, speech, picture

        var errorDescription: String? {
            switch self {
            case .usage: "usage: HUD \(SketchDemo.flag) beats.json [--silent] [--hud folder] [--frames folder]"
            case .speech: "the sentence could not be spoken"
            case .picture: "the drawing could not be written"
            }
        }
    }
}

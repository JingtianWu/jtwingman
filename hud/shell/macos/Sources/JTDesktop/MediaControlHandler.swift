import Foundation

public enum MediaControlAction: String, CaseIterable, Sendable, Equatable, Codable {
    case play
    case pause
    case toggle
    case next
    case previous
    case seek
    case shuffle
    case `repeat`
    case nowPlaying = "now_playing"
    case playItem = "play_item"
}

/// What `play_item` plays from the user's Apple Music library.
public enum MediaItemKind: String, CaseIterable, Sendable, Equatable, Codable {
    case playlist
    case album
    case song
}

public struct MediaControlArguments: Sendable, Equatable, Codable {
    public let action: MediaControlAction
    /// Seconds from the start of the track, for `seek` only.
    public let position: Double?
    /// For `play_item`: what to play, by its name.
    public let kind: MediaItemKind?
    public let name: String?
    /// For `play_item` of a song: its artist, when given.
    public let artist: String?
    /// For `play_item` of a playlist or album: shuffle on or off; off when omitted.
    public let shuffle: Bool?

    public init(
        action: MediaControlAction,
        position: Double? = nil,
        kind: MediaItemKind? = nil,
        name: String? = nil,
        artist: String? = nil,
        shuffle: Bool? = nil
    ) {
        self.action = action
        self.position = position
        self.kind = kind
        self.name = name
        self.artist = artist
        self.shuffle = shuffle
    }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        action = try container.decode(MediaControlAction.self, forKey: .action)
        position = try container.decodeIfPresent(Double.self, forKey: .position)
        kind = try container.decodeIfPresent(MediaItemKind.self, forKey: .kind)
        name = try container.decodeIfPresent(String.self, forKey: .name)
        artist = try container.decodeIfPresent(String.self, forKey: .artist)
        shuffle = try container.decodeIfPresent(Bool.self, forKey: .shuffle)
        func refuse(_ key: CodingKeys, _ reason: String) -> DecodingError {
            DecodingError.dataCorruptedError(forKey: key, in: container, debugDescription: reason)
        }
        if action == .seek {
            guard let position, position.isFinite, position >= 0 else {
                throw refuse(.position, "seek needs a position of zero or more seconds.")
            }
        } else if position != nil {
            throw refuse(.position, "Only seek takes a position.")
        }
        if action == .playItem {
            guard let kind else { throw refuse(.kind, "play_item needs a kind.") }
            guard let name, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw refuse(.name, "play_item needs a name.")
            }
            if artist != nil, kind != .song {
                throw refuse(.artist, "Only a song takes an artist.")
            }
            if shuffle != nil, kind == .song {
                throw refuse(.shuffle, "A song takes no shuffle.")
            }
        } else if kind != nil || name != nil || artist != nil || shuffle != nil {
            throw refuse(.kind, "Only play_item takes a kind, name, artist or shuffle.")
        }
    }

    static let argumentNames: Set<String> = ["action", "position", "kind", "name", "artist", "shuffle"]

    public static let jsonSchema: JSONValue = .object([
        "type": .string("object"),
        "properties": .object([
            "action": .object([
                "type": .string("string"),
                "enum": .array(MediaControlAction.allCases.map { .string($0.rawValue) }),
                "description": .string("What to do with the media that is playing, or play_item to play something from Apple Music."),
            ]),
            "position": .object([
                "type": .string("number"),
                "minimum": .integer(0),
                "description": .string("Seconds from the start of the track. Required for seek; omit otherwise."),
            ]),
            "kind": .object([
                "type": .string("string"),
                "enum": .array(MediaItemKind.allCases.map { .string($0.rawValue) }),
                "description": .string("For play_item: what to play. Required for play_item; omit otherwise."),
            ]),
            "name": .object([
                "type": .string("string"),
                "description": .string("For play_item: the playlist's, album's or song's name. Required for play_item; omit otherwise."),
            ]),
            "artist": .object([
                "type": .string("string"),
                "description": .string("For play_item of a song: its artist, when the user names one."),
            ]),
            "shuffle": .object([
                "type": .string("boolean"),
                "description": .string("For play_item of a playlist or album: true to shuffle it; it plays in order when omitted."),
            ]),
        ]),
        "required": .array([.string("action")]),
        "additionalProperties": .bool(false),
    ])
}

/// One run of the media adapter.
public enum MediaAdapterRun: Sendable, Equatable {
    case exited(status: Int32, output: Data)
    /// The run passed its limit and was stopped.
    case timedOut
    case couldNotStart
    /// The adapter is not carried beside the helper.
    case missing
}

public protocol MediaAdapterRunning: Sendable {
    func run(_ arguments: [String]) async -> MediaAdapterRun
}

/// The MediaRemote adapter: its script run by `/usr/bin/perl`, which macOS lets use MediaRemote,
/// loading the adapter framework. The packaged app carries both, with the test client, in a
/// `media` folder beside the helper.
public struct PerlMediaAdapter: MediaAdapterRunning {
    public static let limit: Duration = .seconds(10)

    let perl: URL
    let script: URL
    let framework: URL
    let testClient: URL
    let limit: Duration

    public init(
        directory: URL,
        perl: URL = URL(fileURLWithPath: "/usr/bin/perl"),
        limit: Duration = PerlMediaAdapter.limit
    ) {
        self.perl = perl
        script = directory.appendingPathComponent("mediaremote-adapter.pl")
        framework = directory.appendingPathComponent("MediaRemoteAdapter.framework", isDirectory: true)
        testClient = directory.appendingPathComponent("MediaRemoteAdapterTestClient")
        self.limit = limit
    }

    /// The adapter in the `media` folder beside this executable.
    public static func carried() -> PerlMediaAdapter {
        let executable = (Bundle.main.executableURL ?? URL(fileURLWithPath: CommandLine.arguments[0]))
            .resolvingSymlinksInPath()
        return PerlMediaAdapter(
            directory: executable.deletingLastPathComponent().appendingPathComponent("media", isDirectory: true)
        )
    }

    var isCarried: Bool {
        let files = FileManager.default
        return files.fileExists(atPath: script.path)
            && files.fileExists(atPath: framework.path)
            && files.isExecutableFile(atPath: testClient.path)
    }

    public func run(_ arguments: [String]) async -> MediaAdapterRun {
        guard isCarried else { return .missing }
        let process = Process()
        process.executableURL = perl
        // The test client's path always goes after the framework's; only `test` uses it.
        process.arguments = [script.path, framework.path, testClient.path] + arguments
        let output = Pipe()
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        process.standardInput = FileHandle.nullDevice
        let exit = OnceValue<Int32>()
        process.terminationHandler = { exit.resolve($0.terminationStatus) }
        do {
            try process.run()
        } catch {
            return .couldNotStart
        }
        let printed = OnceValue<Data>()
        Thread.detachNewThread {
            printed.resolve(output.fileHandleForReading.readDataToEndOfFile())
        }
        guard let status = await exit.wait(upTo: limit) else {
            process.terminate()
            return .timedOut
        }
        // A child the adapter started can keep the pipe open after the adapter exits.
        let data = await printed.wait(upTo: .seconds(1)) ?? Data()
        return .exited(status: status, output: data)
    }
}

/// A value set once, by its source or by a waiter's time limit.
final class OnceValue<Value: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var settled = false
    private var value: Value?
    private var waiters: [CheckedContinuation<Value?, Never>] = []

    func resolve(_ value: Value?) {
        let waiting: [CheckedContinuation<Value?, Never>] = lock.withLock {
            guard !settled else { return [] }
            settled = true
            self.value = value
            defer { waiters = [] }
            return waiters
        }
        for waiter in waiting {
            waiter.resume(returning: value)
        }
    }

    func wait(upTo limit: Duration) async -> Value? {
        let timer = Task {
            guard (try? await Task.sleep(for: limit)) != nil else { return }
            self.resolve(nil)
        }
        defer { timer.cancel() }
        return await withCheckedContinuation { continuation in
            let result: Value?? = lock.withLock {
                guard settled else {
                    waiters.append(continuation)
                    return nil
                }
                return .some(value)
            }
            if let result {
                continuation.resume(returning: result)
            }
        }
    }
}

/// The hardware media keys (`NX_KEYTYPE_PLAY`, `NX_KEYTYPE_NEXT`, `NX_KEYTYPE_PREVIOUS`).
public enum MediaKey: Int, Sendable, Equatable {
    case playPause = 16
    case next = 17
    case previous = 18

    var spoken: String {
        switch self {
        case .playPause: "play/pause"
        case .next: "next"
        case .previous: "previous"
        }
    }
}

public protocol MediaKeyPosting: Sendable {
    /// Whether macOS lets JT post events; checking never prompts.
    func hasPostEventAccess() -> Bool
    func press(_ key: MediaKey)
}

public protocol MediaControlling: Sendable {
    func control(_ arguments: MediaControlArguments) async -> MediaControlResult
}

/// Now playing as the adapter's `get` prints it; other keys are ignored.
struct NowPlayingPayload: Decodable {
    let title: String?
    let artist: String?
    let album: String?
    let duration: Double?
    let elapsedTime: Double?
    let elapsedTimeNow: Double?
    let shuffleMode: Int?
    let repeatMode: Int?
    let playing: Bool?
    let parentApplicationBundleIdentifier: String?
    let bundleIdentifier: String?

    var track: NowPlayingTrack {
        NowPlayingTrack(
            title: title ?? "",
            artist: artist,
            album: album,
            duration: duration,
            elapsedTime: elapsedTimeNow ?? elapsedTime,
            playing: playing ?? false,
            bundleID: parentApplicationBundleIdentifier ?? bundleIdentifier
        )
    }

    var isShuffled: Bool {
        shuffleMode.map { $0 != 1 } ?? false
    }

    /// The adapter's repeat modes: 1 off, 2 the track, 3 all.
    var repeatSetting: Int {
        repeatMode.flatMap { (1...3).contains($0) ? $0 : nil } ?? 1
    }
}

/// JT's fixed scripts for Apple Music. The values of a call are the arguments of their `run`
/// handler, never script text.
enum AppleMusicScripts {
    static let bundleID = "com.apple.Music"

    /// The playlist album tracks are put in to play them in order, in place of any earlier one.
    static let albumPlaylist = "JT DJ"

    /// Arguments: the playlist's name, and `true` to shuffle.
    static let playPlaylist = FixedAppleScript(name: "music-play-playlist", source: """
    on run argv
    \tset itemName to item 1 of argv
    \tset shuffleOn to (item 2 of argv) is "true"
    \ttell application "Music"
    \t\tset matches to (every playlist whose name is itemName)
    \t\tif (count of matches) is 0 then return "missing"
    \t\tset shuffle enabled to shuffleOn
    \t\tplay (item 1 of matches)
    \tend tell
    \treturn "ok"
    end run
    """)

    /// Arguments: words of the album's name, and `true` to shuffle. Its tracks in the library go
    /// into JT's own playlist, which then plays.
    static let playAlbum = FixedAppleScript(name: "music-play-album", source: """
    on run argv
    \tset itemName to item 1 of argv
    \tset shuffleOn to (item 2 of argv) is "true"
    \ttell application "Music"
    \t\tif (count of (every track of library playlist 1 whose album contains itemName)) is 0 then return "missing"
    \t\tif (exists playlist "\(albumPlaylist)") then delete playlist "\(albumPlaylist)"
    \t\tmake new user playlist with properties {name:"\(albumPlaylist)", shuffle:false}
    \t\tduplicate (every track of library playlist 1 whose album contains itemName) to playlist "\(albumPlaylist)"
    \t\tset shuffle enabled to shuffleOn
    \t\tplay playlist "\(albumPlaylist)"
    \tend tell
    \treturn "ok"
    end run
    """)

    /// Arguments: the song's name, and its artist or empty.
    static let playSong = FixedAppleScript(name: "music-play-song", source: """
    on run argv
    \tset itemName to item 1 of argv
    \tset artistName to item 2 of argv
    \ttell application "Music"
    \t\tif artistName is "" then
    \t\t\tset matches to (every track of library playlist 1 whose name is itemName)
    \t\telse
    \t\t\tset matches to (every track of library playlist 1 whose name is itemName and artist is artistName)
    \t\tend if
    \t\tif (count of matches) is 0 then return "missing"
    \t\tplay (item 1 of matches)
    \tend tell
    \treturn "ok"
    end run
    """)

    /// No arguments. Whether it plays, then the track's title, artist, album, position and
    /// length; `nothing` when Music isn't open or has no track. It never opens Music.
    static let nowPlaying = FixedAppleScript(name: "music-now-playing", source: """
    on run argv
    \tset FS to character id 31
    \tset RS to character id 30
    \tif application "Music" is not running then return "nothing"
    \ttell application "Music"
    \t\ttry
    \t\t\tset playerState to player state is playing
    \t\t\tset currentTrackName to name of current track
    \t\t\tset currentTrackArtist to artist of current track
    \t\t\tset currentTrackAlbum to album of current track
    \t\t\tset trackPosition to player position
    \t\t\tset trackDuration to duration of current track
    \t\t\treturn "ok" & RS & (playerState as text) & FS & (trackPosition as text) & FS & (trackDuration as text) & FS & currentTrackArtist & FS & currentTrackAlbum & FS & currentTrackName
    \t\ton error
    \t\t\treturn "nothing"
    \t\tend try
    \tend tell
    end run
    """)

    static let all: [FixedAppleScript] = [playPlaylist, playAlbum, playSong, nowPlaying]
}

/// Media control for whatever app is playing, through the MediaRemote adapter. The adapter is
/// tested once per helper start; while it doesn't work, play, pause, toggle, next and previous
/// press the media keys, now playing reads Apple Music when it is open, and seek, shuffle and
/// repeat are unavailable. Playing a named item goes to Apple Music through JT's fixed scripts.
public actor MediaController: MediaControlling {
    private let adapter: any MediaAdapterRunning
    private let keys: any MediaKeyPosting
    private let scripts: any AppleScriptRunning
    private let applications: any RunningApplicationChecking
    private var adapterCheck: Task<Bool, Never>?

    public init(
        adapter: any MediaAdapterRunning = PerlMediaAdapter.carried(),
        keys: any MediaKeyPosting = SystemMediaKeyPoster(),
        scripts: any AppleScriptRunning = OsascriptRunner(),
        applications: any RunningApplicationChecking = WorkspaceRunningApplications()
    ) {
        self.adapter = adapter
        self.keys = keys
        self.scripts = scripts
        self.applications = applications
    }

    public func control(_ arguments: MediaControlArguments) async -> MediaControlResult {
        if arguments.action == .playItem {
            return await playItem(arguments)
        }
        let works = await adapterWorks()
        switch arguments.action {
        case .play, .pause, .toggle, .next, .previous:
            return works ? await send(arguments.action) : press(arguments.action)
        case .seek:
            guard works else { return Self.needsAdapter("Seeking") }
            return await seek(to: arguments.position ?? 0)
        case .shuffle:
            guard works else { return Self.needsAdapter("Shuffle") }
            return await toggleShuffle()
        case .repeat:
            guard works else { return Self.needsAdapter("Repeat") }
            return await cycleRepeat()
        case .nowPlaying:
            guard works else { return await musicNowPlaying() }
            return await nowPlaying()
        case .playItem:
            return await playItem(arguments)
        }
    }

    /// Plays a playlist, album or song from the library in Apple Music, which opens it if needed.
    private func playItem(_ arguments: MediaControlArguments) async -> MediaControlResult {
        let name = arguments.name ?? ""
        let shuffle = arguments.shuffle == true ? "true" : "false"
        let (script, values, what): (FixedAppleScript, [String], String) = switch arguments.kind ?? .song {
        case .playlist: (AppleMusicScripts.playPlaylist, [name, shuffle], "playlist")
        case .album: (AppleMusicScripts.playAlbum, [name, shuffle], "album")
        case .song: (AppleMusicScripts.playSong, [name, arguments.artist ?? ""], "song")
        }
        switch await scripts.run(script, arguments: values) {
        case .exited(status: 0, let output, _):
            switch output.trimmingCharacters(in: .whitespacesAndNewlines) {
            case "ok": return Self.completed("The \(what) is playing in Apple Music.")
            case "missing": return Self.failed("No \(what) by that name is in the Apple Music library.")
            default: return Self.failed("Apple Music gave an answer JT couldn't read.")
            }
        case .exited(_, _, let error):
            return Self.failed(AppleScriptAnswer.isNotPermitted(error)
                ? Self.musicNotPermitted
                : "Apple Music could not play the \(what).")
        case .timedOut:
            return Self.failed("Apple Music didn't answer in time.")
        case .couldNotStart:
            return Self.failed("Apple Music could not be reached.")
        }
    }

    /// What's playing in Apple Music, when the adapter doesn't work. Music is asked only when it
    /// is open, so asking never opens it.
    private func musicNowPlaying() async -> MediaControlResult {
        let unavailable = Self.failed("What's playing is unavailable.")
        guard applications.isRunning(AppleMusicScripts.bundleID) else { return unavailable }
        switch await scripts.run(AppleMusicScripts.nowPlaying, arguments: []) {
        case .exited(status: 0, let output, _):
            let records = AppleScriptAnswer.records(output, fields: 6)
            switch records.first?.first?.trimmingCharacters(in: .whitespacesAndNewlines) {
            case "nothing":
                return Self.completed("Apple Music has nothing playing; what other apps play is unavailable.")
            case "ok":
                guard records.count == 2, records[1].count == 6 else { return unavailable }
                let fields = records[1]
                let track = NowPlayingTrack(
                    title: fields[5],
                    artist: fields[3].isEmpty ? nil : fields[3],
                    album: fields[4].isEmpty ? nil : fields[4],
                    duration: AppleScriptAnswer.number(fields[2]),
                    elapsedTime: AppleScriptAnswer.number(fields[1]),
                    playing: fields[0] == "true",
                    bundleID: AppleMusicScripts.bundleID
                )
                return MediaControlResult(
                    state: .completed,
                    message: track.playing ? "Now playing." : "Paused.",
                    nowPlaying: track
                )
            default:
                return unavailable
            }
        case .exited(_, _, let error):
            return AppleScriptAnswer.isNotPermitted(error) ? Self.failed(Self.musicNotPermitted) : unavailable
        case .timedOut, .couldNotStart:
            return unavailable
        }
    }

    private static let musicNotPermitted =
        "JT isn't allowed to control Apple Music. The user can allow it in System Settings, Privacy & Security, Automation."

    /// The adapter's `test`: exit 1 means macOS no longer lets it read or control media. Any
    /// other outcome counts as working, and an adapter that isn't carried as not working.
    private func adapterWorks() async -> Bool {
        if let adapterCheck {
            return await adapterCheck.value
        }
        let adapter = adapter
        let check = Task {
            switch await adapter.run(["test"]) {
            case .exited(status: 1, _), .missing: false
            case .exited, .timedOut, .couldNotStart: true
            }
        }
        adapterCheck = check
        return await check.value
    }

    private func send(_ action: MediaControlAction) async -> MediaControlResult {
        let (command, name): (Int, String) = switch action {
        case .play: (0, "Play")
        case .pause: (1, "Pause")
        case .next: (4, "Next track")
        case .previous: (5, "Previous track")
        default: (2, "Play/pause")
        }
        guard case .exited(status: 0, _) = await adapter.run(["send", String(command)]) else {
            return Self.failed("\(name) could not be sent to the media app.")
        }
        return Self.completed("\(name) was sent to the media app.")
    }

    private func press(_ action: MediaControlAction) -> MediaControlResult {
        let key: MediaKey = switch action {
        case .next: .next
        case .previous: .previous
        default: .playPause
        }
        guard keys.hasPostEventAccess() else {
            return Self.failed("Accessibility permission is required to press the media keys.")
        }
        keys.press(key)
        return Self.completed(
            "macOS doesn't let JT reach the media app directly, so the \(key.spoken) media key was pressed."
        )
    }

    private func seek(to position: Double) async -> MediaControlResult {
        let micros = Int((position * 1_000_000).rounded())
        guard case .exited(status: 0, _) = await adapter.run(["seek", String(micros)]) else {
            return Self.failed("The track could not be moved to that position.")
        }
        return Self.completed("Moved to \(Self.clock(position)) in the track.")
    }

    private func toggleShuffle() async -> MediaControlResult {
        let current: NowPlayingPayload
        switch await readNowPlaying() {
        case .playing(let payload): current = payload
        case .nothing: return Self.failed("Nothing is playing.")
        case .unavailable: return Self.failed("Shuffle could not be changed.")
        }
        let on = !current.isShuffled
        guard case .exited(status: 0, _) = await adapter.run(["shuffle", on ? "3" : "1"]) else {
            return Self.failed("Shuffle could not be changed.")
        }
        return Self.completed(on ? "Shuffle is now on." : "Shuffle is now off.")
    }

    /// Off, then all, then the track, then off again.
    private func cycleRepeat() async -> MediaControlResult {
        let current: NowPlayingPayload
        switch await readNowPlaying() {
        case .playing(let payload): current = payload
        case .nothing: return Self.failed("Nothing is playing.")
        case .unavailable: return Self.failed("Repeat could not be changed.")
        }
        let mode = current.repeatSetting == 1 ? 3 : current.repeatSetting - 1
        guard case .exited(status: 0, _) = await adapter.run(["repeat", String(mode)]) else {
            return Self.failed("Repeat could not be changed.")
        }
        let message = switch mode {
        case 3: "Repeat is now on for all tracks."
        case 2: "Repeat is now on for the current track."
        default: "Repeat is now off."
        }
        return Self.completed(message)
    }

    private func nowPlaying() async -> MediaControlResult {
        switch await readNowPlaying() {
        case .playing(let payload):
            let track = payload.track
            return MediaControlResult(
                state: .completed,
                message: track.playing ? "Now playing." : "Paused.",
                nowPlaying: track
            )
        case .nothing:
            return Self.completed("Nothing is playing.")
        case .unavailable:
            return Self.failed("What's playing is unavailable.")
        }
    }

    private enum NowPlayingRead {
        case playing(NowPlayingPayload)
        case nothing
        case unavailable
    }

    private func readNowPlaying() async -> NowPlayingRead {
        guard case .exited(status: 0, let output) = await adapter.run(["get", "--now", "--no-artwork"]) else {
            return .unavailable
        }
        let text = String(decoding: output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        if text == "null" {
            return .nothing
        }
        guard let payload = try? JSONDecoder().decode(NowPlayingPayload.self, from: Data(text.utf8)) else {
            return .unavailable
        }
        return .playing(payload)
    }

    private static func needsAdapter(_ what: String) -> MediaControlResult {
        failed("\(what) is unavailable: macOS doesn't let JT reach the media app directly, and the media keys can only play, pause and skip.")
    }

    private static func completed(_ message: String) -> MediaControlResult {
        MediaControlResult(state: .completed, message: message)
    }

    private static func failed(_ message: String) -> MediaControlResult {
        MediaControlResult(state: .failed, message: message)
    }

    static func clock(_ seconds: Double) -> String {
        let whole = Int(seconds.rounded(.down))
        let (hours, minutes, rest) = (whole / 3600, whole % 3600 / 60, whole % 60)
        return hours > 0
            ? String(format: "%d:%02d:%02d", hours, minutes, rest)
            : String(format: "%d:%02d", minutes, rest)
    }
}

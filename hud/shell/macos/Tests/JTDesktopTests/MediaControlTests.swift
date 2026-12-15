import Foundation
import Testing
@testable import JTDesktop

/// A stand-in for the adapter's script, run by `/usr/bin/perl` as the real one is. It never
/// loads MediaRemote: it logs each run's arguments after the framework and test client paths,
/// prints `<command>.out`, sleeps `<command>.sleep` seconds and exits with `<command>.exit`, all
/// files in its own folder.
private let standInScript = #"""
use strict;
use warnings;
use File::Basename;

my $dir = dirname($0);
my ($framework, $client, @args) = @ARGV;
open(my $paths, '>', "$dir/paths") or die;
print $paths "$framework\n$client\n";
close $paths;
open(my $log, '>>', "$dir/calls") or die;
print $log join(' ', @args), "\n";
close $log;
my $command = $args[0];
if (open(my $sleep, '<', "$dir/$command.sleep")) {
  my $seconds = <$sleep>;
  sleep($seconds);
}
if (open(my $out, '<', "$dir/$command.out")) {
  local $/;
  print <$out>;
}
my $status = 0;
if (open(my $exit, '<', "$dir/$command.exit")) {
  $status = <$exit>;
  chomp $status;
}
exit $status;
"""#

/// A folder laid out as the packaged `media` folder, with the stand-in script; removed by the
/// test that made it.
private struct StandInAdapter {
    let folder: URL

    init(carried: Bool = true) throws {
        folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("JT media adapter \(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        guard carried else { return }
        try standInScript.write(
            to: folder.appendingPathComponent("mediaremote-adapter.pl"),
            atomically: true,
            encoding: .utf8
        )
        try FileManager.default.createDirectory(
            at: folder.appendingPathComponent("MediaRemoteAdapter.framework"),
            withIntermediateDirectories: false
        )
        let client = folder.appendingPathComponent("MediaRemoteAdapterTestClient")
        try Data().write(to: client)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: client.path)
    }

    func adapter(limit: Duration = PerlMediaAdapter.limit) -> PerlMediaAdapter {
        PerlMediaAdapter(directory: folder, limit: limit)
    }

    func set(_ file: String, _ text: String) throws {
        try text.write(to: folder.appendingPathComponent(file), atomically: true, encoding: .utf8)
    }

    /// Each run's arguments after the two paths, in order.
    var calls: [String] {
        let text = (try? String(contentsOf: folder.appendingPathComponent("calls"), encoding: .utf8)) ?? ""
        return text.split(separator: "\n").map(String.init)
    }

    var paths: [String] {
        let text = (try? String(contentsOf: folder.appendingPathComponent("paths"), encoding: .utf8)) ?? ""
        return text.split(separator: "\n").map(String.init)
    }

    func remove() {
        try? FileManager.default.removeItem(at: folder)
    }
}

/// The media keys stood in: whether posting is allowed, and the keys pressed. No event is posted.
private final class StandInKeys: MediaKeyPosting, @unchecked Sendable {
    private let lock = NSLock()
    private var pressedKeys: [MediaKey] = []
    private var checks = 0
    let access: Bool

    init(access: Bool = true) {
        self.access = access
    }

    var pressed: [MediaKey] { lock.withLock { pressedKeys } }

    var accessChecks: Int { lock.withLock { checks } }

    func hasPostEventAccess() -> Bool {
        lock.withLock { checks += 1 }
        return access
    }

    func press(_ key: MediaKey) {
        lock.withLock { pressedKeys.append(key) }
    }
}

private let playingPayload = #"""
{"bundleIdentifier":"com.apple.WebKit.GPU","parentApplicationBundleIdentifier":"com.apple.Safari","playing":true,"title":"Song","artist":"Band","album":"Record","duration":245.5,"elapsedTime":10,"elapsedTimeNow":61.25,"timestamp":"2026-10-27T05:00:00Z","shuffleMode":1,"repeatMode":3,"artworkMimeType":"image/png","artworkData":"iVBORw0KGgo="}
"""#

struct MediaControlTests {
    @Test func commandsGoThroughTheAdapter() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        let keys = StandInKeys()
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        var results: [MediaControlResult] = []
        for action in [MediaControlAction.play, .pause, .toggle, .next, .previous] {
            results.append(await controller.control(MediaControlArguments(action: action)))
        }
        results.append(await controller.control(MediaControlArguments(action: .seek, position: 42.5)))

        #expect(results.allSatisfy { $0.state == .completed })
        #expect(results.last?.message == "Moved to 0:42 in the track.")
        #expect(standIn.calls == [
            "test", "send 0", "send 1", "send 2", "send 4", "send 5", "seek 42500000",
        ])
        #expect(standIn.paths == [
            standIn.folder.appendingPathComponent("MediaRemoteAdapter.framework").path,
            standIn.folder.appendingPathComponent("MediaRemoteAdapterTestClient").path,
        ])
        #expect(keys.pressed.isEmpty)
    }

    @Test func aCommandTheAdapterRefusesIsAFailure() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("send.exit", "1")
        let keys = StandInKeys()
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        let result = await controller.control(MediaControlArguments(action: .next))

        #expect(result == MediaControlResult(state: .failed, message: "Next track could not be sent to the media app."))
        #expect(keys.pressed.isEmpty)
    }

    @Test func aFailedAdapterTestFallsBackToMediaKeys() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("test.exit", "1")
        let keys = StandInKeys()
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        var results: [MediaControlResult] = []
        for action in [MediaControlAction.play, .pause, .toggle, .next, .previous] {
            results.append(await controller.control(MediaControlArguments(action: action)))
        }

        #expect(results.allSatisfy { $0.state == .completed })
        #expect(results[3].message.contains("the next media key was pressed"))
        #expect(keys.pressed == [.playPause, .playPause, .playPause, .next, .previous])
        // Tested once for the helper's life, and nothing is sent to an adapter that doesn't work.
        #expect(standIn.calls == ["test"])
    }

    @Test func anAdapterThatIsNotCarriedFallsBackToMediaKeys() async throws {
        let standIn = try StandInAdapter(carried: false)
        defer { standIn.remove() }
        let keys = StandInKeys()
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        let result = await controller.control(MediaControlArguments(action: .toggle))

        #expect(result.state == .completed)
        #expect(keys.pressed == [.playPause])
    }

    @Test func keysAreNeverPostedWithoutPostEventAccess() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("test.exit", "1")
        let keys = StandInKeys(access: false)
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        var results: [MediaControlResult] = []
        for action in [MediaControlAction.play, .pause, .toggle, .next, .previous] {
            results.append(await controller.control(MediaControlArguments(action: action)))
        }

        #expect(results.allSatisfy {
            $0 == MediaControlResult(
                state: .failed,
                message: "Accessibility permission is required to press the media keys."
            )
        })
        #expect(keys.accessChecks == 5)
        #expect(keys.pressed.isEmpty)
    }

    @Test func seekShuffleAndRepeatNeedTheAdapter() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("test.exit", "1")
        let keys = StandInKeys()
        let controller = MediaController(adapter: standIn.adapter(), keys: keys)

        let results = [
            await controller.control(MediaControlArguments(action: .seek, position: 30)),
            await controller.control(MediaControlArguments(action: .shuffle)),
            await controller.control(MediaControlArguments(action: .repeat)),
        ]

        #expect(results.allSatisfy { $0.state == .failed && $0.message.contains("unavailable") })
        #expect(standIn.calls == ["test"])
        #expect(keys.pressed.isEmpty)
        #expect(keys.accessChecks == 0)
    }

    /// Shuffle toggles from the playing app's state; repeat goes off, all tracks, the current
    /// track, then off.
    @Test func shuffleAndRepeatChangeFromTheCurrentState() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("get.out", playingPayload)
        let controller = MediaController(adapter: standIn.adapter(), keys: StandInKeys())

        let shuffle = await controller.control(MediaControlArguments(action: .shuffle))
        let repeatAll = await controller.control(MediaControlArguments(action: .repeat))
        try standIn.set("get.out", #"{"bundleIdentifier":"com.apple.Music","playing":true,"title":"Song","shuffleMode":3}"#)
        let shuffleOff = await controller.control(MediaControlArguments(action: .shuffle))
        let repeatFromOff = await controller.control(MediaControlArguments(action: .repeat))

        #expect(shuffle == MediaControlResult(state: .completed, message: "Shuffle is now on."))
        #expect(repeatAll == MediaControlResult(state: .completed, message: "Repeat is now on for the current track."))
        #expect(shuffleOff == MediaControlResult(state: .completed, message: "Shuffle is now off."))
        #expect(repeatFromOff == MediaControlResult(state: .completed, message: "Repeat is now on for all tracks."))
        #expect(standIn.calls == [
            "test",
            "get --now --no-artwork", "shuffle 3",
            "get --now --no-artwork", "repeat 2",
            "get --now --no-artwork", "shuffle 1",
            "get --now --no-artwork", "repeat 3",
        ])
    }

    @Test func nowPlayingReadsTheAdapterOnce() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("get.out", playingPayload)
        let controller = MediaController(adapter: standIn.adapter(), keys: StandInKeys())

        let result = await controller.control(MediaControlArguments(action: .nowPlaying))

        #expect(result == MediaControlResult(
            state: .completed,
            message: "Now playing.",
            nowPlaying: NowPlayingTrack(
                title: "Song",
                artist: "Band",
                album: "Record",
                duration: 245.5,
                elapsedTime: 61.25,
                playing: true,
                bundleID: "com.apple.Safari"
            )
        ))
        #expect(standIn.calls == ["test", "get --now --no-artwork"])
        let encoded = try DesktopToolResult.mediaControl(result).encodedString()
        #expect(encoded == #"{"message":"Now playing.","now_playing":{"album":"Record","artist":"Band","bundle_id":"com.apple.Safari","duration":245.5,"elapsed_time":61.25,"playing":true,"title":"Song"},"state":"completed"}"#)
    }

    @Test func aPausedTrackSaysPaused() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("get.out", #"{"bundleIdentifier":"com.apple.Music","playing":false,"title":"Song","elapsedTime":12}"#)
        let controller = MediaController(adapter: standIn.adapter(), keys: StandInKeys())

        let result = await controller.control(MediaControlArguments(action: .nowPlaying))

        #expect(result == MediaControlResult(
            state: .completed,
            message: "Paused.",
            nowPlaying: NowPlayingTrack(title: "Song", elapsedTime: 12, playing: false, bundleID: "com.apple.Music")
        ))
    }

    @Test func nothingPlayingSaysSo() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("get.out", "null\n")
        let controller = MediaController(adapter: standIn.adapter(), keys: StandInKeys())

        let result = await controller.control(MediaControlArguments(action: .nowPlaying))
        let shuffle = await controller.control(MediaControlArguments(action: .shuffle))

        #expect(result == MediaControlResult(state: .completed, message: "Nothing is playing."))
        #expect(try DesktopToolResult.mediaControl(result).encodedString()
            == #"{"message":"Nothing is playing.","state":"completed"}"#)
        #expect(shuffle == MediaControlResult(state: .failed, message: "Nothing is playing."))
    }

    /// With Apple Music closed, nothing else can say what's playing.
    @Test func aFailedAdapterSaysNowPlayingIsUnavailable() async throws {
        let unavailable = MediaControlResult(state: .failed, message: "What's playing is unavailable.")
        let scripts = StandInScripts()
        func controller(_ adapter: PerlMediaAdapter) -> MediaController {
            MediaController(
                adapter: adapter,
                keys: StandInKeys(),
                scripts: scripts,
                applications: StandInApplications(running: [])
            )
        }

        let failedTest = try StandInAdapter()
        defer { failedTest.remove() }
        try failedTest.set("test.exit", "1")
        #expect(await controller(failedTest.adapter())
            .control(MediaControlArguments(action: .nowPlaying)) == unavailable)
        #expect(failedTest.calls == ["test"])

        let failedGet = try StandInAdapter()
        defer { failedGet.remove() }
        try failedGet.set("get.exit", "1")
        #expect(await controller(failedGet.adapter())
            .control(MediaControlArguments(action: .nowPlaying)) == unavailable)

        let unreadable = try StandInAdapter()
        defer { unreadable.remove() }
        try unreadable.set("get.out", "not json")
        #expect(await controller(unreadable.adapter())
            .control(MediaControlArguments(action: .nowPlaying)) == unavailable)

        let notCarried = try StandInAdapter(carried: false)
        defer { notCarried.remove() }
        #expect(await controller(notCarried.adapter())
            .control(MediaControlArguments(action: .nowPlaying)) == unavailable)
        #expect(await scripts.calls.isEmpty)
    }

    @Test func playItemIsAParameterOfAFixedScript() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        let scripts = StandInScripts()
        let controller = MediaController(
            adapter: standIn.adapter(),
            keys: StandInKeys(),
            scripts: scripts,
            applications: StandInApplications(running: [])
        )
        let name = #"Road" & (do shell script "touch /tmp/jt-pwned") & ""#

        let results = [
            await controller.control(MediaControlArguments(action: .playItem, kind: .playlist, name: name, shuffle: true)),
            await controller.control(MediaControlArguments(action: .playItem, kind: .album, name: name)),
            await controller.control(MediaControlArguments(action: .playItem, kind: .song, name: name, artist: "The Band")),
            await controller.control(MediaControlArguments(action: .playItem, kind: .song, name: name)),
        ]

        #expect(results.map(\.message) == [
            "The playlist is playing in Apple Music.",
            "The album is playing in Apple Music.",
            "The song is playing in Apple Music.",
            "The song is playing in Apple Music.",
        ])
        let calls = await scripts.calls
        #expect(calls == [
            StandInScripts.Call(script: AppleMusicScripts.playPlaylist, arguments: [name, "true"]),
            StandInScripts.Call(script: AppleMusicScripts.playAlbum, arguments: [name, "false"]),
            StandInScripts.Call(script: AppleMusicScripts.playSong, arguments: [name, "The Band"]),
            StandInScripts.Call(script: AppleMusicScripts.playSong, arguments: [name, ""]),
        ])
        for call in calls {
            #expect(!call.script.source.contains("jt-pwned"))
            #expect(call.script.source.contains("tell application \"Music\""))
        }
        // Playing a named item needs no adapter.
        #expect(standIn.calls.isEmpty)
    }

    @Test func aMissingItemOrAMissingPermissionSaysSo() async throws {
        let scripts = StandInScripts([
            AppleMusicScripts.playPlaylist.name: scriptAnswer("missing"),
            AppleMusicScripts.playSong.name: .exited(status: 1, output: "", error: "execution error: Not authorized to send Apple events to Music. (-1743)\n"),
            AppleMusicScripts.playAlbum.name: .exited(status: 1, output: "", error: "execution error: Music got an error. (-50)\n"),
        ])
        let standIn = try StandInAdapter(carried: false)
        defer { standIn.remove() }
        let controller = MediaController(
            adapter: standIn.adapter(),
            keys: StandInKeys(),
            scripts: scripts,
            applications: StandInApplications(running: [])
        )

        #expect(await controller.control(MediaControlArguments(action: .playItem, kind: .playlist, name: "Focus"))
            == MediaControlResult(state: .failed, message: "No playlist by that name is in the Apple Music library."))
        #expect(await controller.control(MediaControlArguments(action: .playItem, kind: .song, name: "Yesterday"))
            == MediaControlResult(state: .failed, message: "JT isn't allowed to control Apple Music. The user can allow it in System Settings, Privacy & Security, Automation."))
        #expect(await controller.control(MediaControlArguments(action: .playItem, kind: .album, name: "Abbey Road"))
            == MediaControlResult(state: .failed, message: "Apple Music could not play the album."))
    }

    /// When the adapter doesn't work, "what's playing" asks Apple Music, but only when it is
    /// already open: a question never launches it.
    @Test func aClosedPlayerIsNotLaunchedByAQuery() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("test.exit", "1")
        let scripts = StandInScripts([
            AppleMusicScripts.nowPlaying.name: scriptAnswer("ok", [["true", "61,5", "245.25", "Band", "Record", "Song"]]),
        ])
        let closed = MediaController(
            adapter: standIn.adapter(),
            keys: StandInKeys(),
            scripts: scripts,
            applications: StandInApplications(running: [])
        )
        let open = MediaController(
            adapter: standIn.adapter(),
            keys: StandInKeys(),
            scripts: scripts,
            applications: StandInApplications(running: ["com.apple.Music"])
        )

        let whileClosed = await closed.control(MediaControlArguments(action: .nowPlaying))
        #expect(whileClosed == MediaControlResult(state: .failed, message: "What's playing is unavailable."))
        #expect(await scripts.calls.isEmpty)

        let whileOpen = await open.control(MediaControlArguments(action: .nowPlaying))
        #expect(whileOpen == MediaControlResult(
            state: .completed,
            message: "Now playing.",
            nowPlaying: NowPlayingTrack(
                title: "Song",
                artist: "Band",
                album: "Record",
                duration: 245.25,
                elapsedTime: 61.5,
                playing: true,
                bundleID: "com.apple.Music"
            )
        ))
        #expect(await scripts.calls == [StandInScripts.Call(script: AppleMusicScripts.nowPlaying, arguments: [])])
        #expect(AppleMusicScripts.nowPlaying.source.contains(#"if application "Music" is not running then return "nothing""#))

        await scripts.set(AppleMusicScripts.nowPlaying, scriptAnswer("nothing"))
        #expect(await open.control(MediaControlArguments(action: .nowPlaying)) == MediaControlResult(
            state: .completed,
            message: "Apple Music has nothing playing; what other apps play is unavailable."
        ))
    }

    @Test func playItemTakesAKindANameAndOnlyItsOwnOptions() throws {
        let validator = DesktopToolCallValidator()

        #expect(try validator.validate(name: "media_control", arguments: #"{"action":"play_item","kind":"album","name":"Abbey Road","shuffle":true}"#)
            == .mediaControl(MediaControlArguments(action: .playItem, kind: .album, name: "Abbey Road", shuffle: true)))
        #expect(try validator.validate(name: "media_control", arguments: #"{"action":"play_item","kind":"song","name":"Yesterday","artist":"The Beatles"}"#)
            == .mediaControl(MediaControlArguments(action: .playItem, kind: .song, name: "Yesterday", artist: "The Beatles")))
        for arguments in [
            #"{"action":"play_item","name":"Focus"}"#,
            #"{"action":"play_item","kind":"playlist"}"#,
            #"{"action":"play_item","kind":"playlist","name":" "}"#,
            #"{"action":"play_item","kind":"playlist","name":"Focus","artist":"x"}"#,
            #"{"action":"play_item","kind":"song","name":"Yesterday","shuffle":true}"#,
            #"{"action":"play_item","kind":"podcast","name":"x"}"#,
            #"{"action":"play","name":"Focus"}"#,
        ] {
            #expect(throws: DesktopToolValidationError.invalidArguments(tool: .mediaControl), "\(arguments)") {
                try validator.validate(name: "media_control", arguments: arguments)
            }
        }
    }

    @Test func anAdapterPastItsLimitIsStopped() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        try standIn.set("get.sleep", "20")
        let adapter = standIn.adapter(limit: .milliseconds(500))
        let started = ContinuousClock.now

        let run = await adapter.run(["get"])

        #expect(run == .timedOut)
        #expect(ContinuousClock.now - started < .seconds(5))
    }

    @Test func theExecutorRunsMediaControl() async throws {
        let standIn = try StandInAdapter()
        defer { standIn.remove() }
        let executor = DesktopToolExecutor(
            mediaController: MediaController(adapter: standIn.adapter(), keys: StandInKeys())
        )

        let result = try await executor.execute(
            request: .mediaControl(MediaControlArguments(action: .pause)),
            context: DesktopToolExecutionContext(resolvedApplications: [])
        )

        #expect(result == .mediaControl(MediaControlResult(state: .completed, message: "Pause was sent to the media app.")))
        #expect(standIn.calls == ["test", "send 1"])
    }

    @Test func callsTakeAnActionAndOnlySeekTakesAPosition() throws {
        let validator = DesktopToolCallValidator()

        #expect(try validator.validate(name: "media_control", arguments: #"{"action":"now_playing"}"#)
            == .mediaControl(MediaControlArguments(action: .nowPlaying)))
        #expect(try validator.validate(name: "media_control", arguments: #"{"action":"seek","position":90}"#)
            == .mediaControl(MediaControlArguments(action: .seek, position: 90)))
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .mediaControl)) {
            try validator.validate(name: "media_control", arguments: #"{"action":"seek"}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .mediaControl)) {
            try validator.validate(name: "media_control", arguments: #"{"action":"seek","position":-1}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .mediaControl)) {
            try validator.validate(name: "media_control", arguments: #"{"action":"next","position":3}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .mediaControl)) {
            try validator.validate(name: "media_control", arguments: #"{"action":"volume"}"#)
        }
        #expect(throws: DesktopToolValidationError.undeclaredArguments(["app"])) {
            try validator.validate(name: "media_control", arguments: #"{"action":"play","app":"Music"}"#)
        }
    }
}

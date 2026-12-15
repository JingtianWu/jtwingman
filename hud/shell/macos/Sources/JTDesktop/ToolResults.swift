import Foundation
import JTWingmanComputerUse

public enum OpenAppResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed
}

public struct OpenAppResult: Sendable, Equatable, Codable {
    public let state: OpenAppResultState
    public let message: String

    public init(state: OpenAppResultState, message: String) {
        self.state = state
        self.message = message
    }
}

public enum CloseWindowResultState: String, CaseIterable, Sendable, Equatable,
    Codable
{
    case completed
    case failed
}

public struct CloseWindowResult: Sendable, Equatable, Codable {
    public let state: CloseWindowResultState
    public let message: String

    public init(state: CloseWindowResultState, message: String) {
        self.state = state
        self.message = message
    }
}

public enum OpenURLResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed
}

public struct OpenURLResult: Sendable, Equatable, Codable {
    public let state: OpenURLResultState
    public let message: String

    public init(state: OpenURLResultState, message: String) {
        self.state = state
        self.message = message
    }
}

public enum SearchWebResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed
}

public struct SearchWebResult: Sendable, Equatable, Codable {
    public let state: SearchWebResultState
    public let message: String

    public init(state: SearchWebResultState, message: String) {
        self.state = state
        self.message = message
    }
}

public enum BrowserActionResultState: String, CaseIterable, Sendable, Equatable,
    Codable
{
    case completed
    case failed
}

public struct BrowserActionResult: Sendable, Equatable, Codable {
    public let state: BrowserActionResultState
    public let message: String
    public let bundleID: String?
    public let windowID: UInt32?
    public let navigation: BrowserNavigationReceipt?

    public init(
        state: BrowserActionResultState,
        message: String,
        bundleID: String? = nil,
        windowID: UInt32? = nil,
        navigation: BrowserNavigationReceipt? = nil
    ) {
        self.state = state
        self.message = message
        self.bundleID = bundleID
        self.windowID = windowID
        self.navigation = navigation
    }

    enum CodingKeys: String, CodingKey {
        case state
        case message
        case bundleID = "bundle_id"
        case windowID = "window_id"
        case navigation = "browser_navigation"
    }
}

public enum OpenFileResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed
}

public struct OpenFileResult: Sendable, Equatable, Codable {
    public let state: OpenFileResultState
    public let message: String

    public init(state: OpenFileResultState, message: String) {
        self.state = state
        self.message = message
    }
}

public enum ToolResultDisposition: Sendable, Equatable {
    case completedOrStarted
    case failed
}

public extension OpenAppResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public extension CloseWindowResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public extension OpenURLResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public extension SearchWebResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public extension BrowserActionResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public extension OpenFileResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public enum MediaControlResultState: String, CaseIterable, Sendable, Equatable,
    Codable
{
    case completed
    case failed
}

/// The track the playing app reports, without artwork.
public struct NowPlayingTrack: Sendable, Equatable, Codable {
    public let title: String
    public let artist: String?
    public let album: String?
    /// Seconds.
    public let duration: Double?
    /// Seconds played.
    public let elapsedTime: Double?
    public let playing: Bool
    public let bundleID: String?

    public init(
        title: String,
        artist: String? = nil,
        album: String? = nil,
        duration: Double? = nil,
        elapsedTime: Double? = nil,
        playing: Bool,
        bundleID: String? = nil
    ) {
        self.title = title
        self.artist = artist
        self.album = album
        self.duration = duration
        self.elapsedTime = elapsedTime
        self.playing = playing
        self.bundleID = bundleID
    }

    enum CodingKeys: String, CodingKey {
        case title
        case artist
        case album
        case duration
        case elapsedTime = "elapsed_time"
        case playing
        case bundleID = "bundle_id"
    }
}

public struct MediaControlResult: Sendable, Equatable, Codable {
    public let state: MediaControlResultState
    public let message: String
    public let nowPlaying: NowPlayingTrack?

    public init(
        state: MediaControlResultState,
        message: String,
        nowPlaying: NowPlayingTrack? = nil
    ) {
        self.state = state
        self.message = message
        self.nowPlaying = nowPlaying
    }

    enum CodingKeys: String, CodingKey {
        case state
        case message
        case nowPlaying = "now_playing"
    }
}

public extension MediaControlResultState {
    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

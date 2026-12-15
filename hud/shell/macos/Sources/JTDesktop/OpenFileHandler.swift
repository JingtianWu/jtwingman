import AppKit
import Foundation

public enum OpenFileError: Error, Sendable, Equatable {
    case invalidPath
    case notFound
    case application
    case executable
    case noDefaultApplication
    case openFailed
}

/// What opening a file needs from the workspace.
public protocol RealtimeFileWorkspaceServicing: Sendable {
    func itemExists(at url: URL) -> (exists: Bool, isDirectory: Bool)
    func isApplication(at url: URL) -> Bool
    func isExecutableFile(at url: URL) -> Bool
    func defaultApplication(toOpen url: URL) -> URL?
    func open(_ url: URL) async throws
}

public protocol RealtimeOpenFileHandling: Sendable {
    func openFile(_ arguments: OpenFileArguments) async throws -> OpenFileResult
}

/// Opens a local file or folder in its default application. Applications go through
/// `open_app`, and files macOS would run are refused.
public struct SystemRealtimeOpenFileHandler: RealtimeOpenFileHandling {
    private let workspace: any RealtimeFileWorkspaceServicing
    private let homeDirectory: URL

    public init(
        workspace: any RealtimeFileWorkspaceServicing = NSWorkspaceFileService(),
        homeDirectory: URL = FileManager.default.homeDirectoryForCurrentUser
    ) {
        self.workspace = workspace
        self.homeDirectory = homeDirectory
    }

    public func openFile(_ arguments: OpenFileArguments) async throws -> OpenFileResult {
        let url = try resolvedURL(arguments.path)
        let item = workspace.itemExists(at: url)
        guard item.exists else { throw OpenFileError.notFound }
        if workspace.isApplication(at: url) {
            throw OpenFileError.application
        }
        if !item.isDirectory, workspace.isExecutableFile(at: url) {
            throw OpenFileError.executable
        }
        guard workspace.defaultApplication(toOpen: url) != nil else {
            throw OpenFileError.noDefaultApplication
        }
        do {
            try await workspace.open(url)
        } catch {
            if error is CancellationError { throw error }
            throw OpenFileError.openFailed
        }
        return OpenFileResult(
            state: .completed,
            message: "\(url.lastPathComponent) was opened."
        )
    }

    private func resolvedURL(_ path: String) throws -> URL {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        let expanded: String
        if trimmed == "~" {
            expanded = homeDirectory.path
        } else if trimmed.hasPrefix("~/") {
            expanded = homeDirectory.path + "/" + trimmed.dropFirst(2)
        } else {
            expanded = trimmed
        }
        guard expanded.hasPrefix("/"), !expanded.contains("\0") else {
            throw OpenFileError.invalidPath
        }
        return URL(fileURLWithPath: expanded).standardizedFileURL
    }
}

public struct NSWorkspaceFileService: RealtimeFileWorkspaceServicing {
    public init() {}

    public func itemExists(at url: URL) -> (exists: Bool, isDirectory: Bool) {
        var isDirectory: ObjCBool = false
        let exists = FileManager.default.fileExists(
            atPath: url.path,
            isDirectory: &isDirectory
        )
        return (exists, isDirectory.boolValue)
    }

    public func isApplication(at url: URL) -> Bool {
        (try? url.resourceValues(forKeys: [.isApplicationKey]))?.isApplication == true
    }

    public func isExecutableFile(at url: URL) -> Bool {
        if FileManager.default.isExecutableFile(atPath: url.path) {
            return true
        }
        // Terminal runs these when they are opened, executable bit or not.
        return ["command", "tool", "terminal"].contains(url.pathExtension.lowercased())
    }

    public func defaultApplication(toOpen url: URL) -> URL? {
        NSWorkspace.shared.urlForApplication(toOpen: url)
    }

    public func open(_ url: URL) async throws {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        _ = try await NSWorkspace.shared.open(url, configuration: configuration)
    }
}

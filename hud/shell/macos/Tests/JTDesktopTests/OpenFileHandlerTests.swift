import Foundation
import Testing
@testable import JTDesktop

/// A workspace that records what it opens, over the real file system.
private final class RecordingWorkspace: RealtimeFileWorkspaceServicing, @unchecked Sendable {
    private let lock = NSLock()
    private var openedURLs: [URL] = []
    let failsToOpen: Bool

    init(failsToOpen: Bool = false) {
        self.failsToOpen = failsToOpen
    }

    var opened: [URL] {
        lock.withLock { openedURLs }
    }

    func itemExists(at url: URL) -> (exists: Bool, isDirectory: Bool) {
        NSWorkspaceFileService().itemExists(at: url)
    }

    func isApplication(at url: URL) -> Bool {
        url.pathExtension == "app"
    }

    func isExecutableFile(at url: URL) -> Bool {
        NSWorkspaceFileService().isExecutableFile(at: url)
    }

    func defaultApplication(toOpen url: URL) -> URL? {
        url.pathExtension == "unknownkind" ? nil : URL(fileURLWithPath: "/Applications/TextEdit.app")
    }

    func open(_ url: URL) async throws {
        if failsToOpen { throw CocoaError(.fileReadUnknown) }
        lock.withLock { openedURLs.append(url) }
    }
}

struct OpenFileHandlerTests {
    private func temporaryDirectory() throws -> URL {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("open-file-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        return directory
    }

    @Test func opensAFileInItsDefaultApplication() async throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("notes.txt")
        try "notes".write(to: file, atomically: true, encoding: .utf8)
        let workspace = RecordingWorkspace()

        let result = try await SystemRealtimeOpenFileHandler(workspace: workspace)
            .openFile(OpenFileArguments(path: file.path))

        #expect(result == OpenFileResult(state: .completed, message: "notes.txt was opened."))
        #expect(workspace.opened == [file.standardizedFileURL])
    }

    @Test func expandsTheHomeFolder() async throws {
        let home = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: home) }
        try "draft".write(to: home.appendingPathComponent("draft.md"), atomically: true, encoding: .utf8)
        let workspace = RecordingWorkspace()

        _ = try await SystemRealtimeOpenFileHandler(workspace: workspace, homeDirectory: home)
            .openFile(OpenFileArguments(path: "~/draft.md"))

        #expect(workspace.opened.map(\.lastPathComponent) == ["draft.md"])
    }

    @Test func refusesWhatItShouldNotOpenAndOpensNothing() async throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let script = directory.appendingPathComponent("run.sh")
        try "#!/bin/sh\n".write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let command = directory.appendingPathComponent("go.command")
        try "echo hi\n".write(to: command, atomically: true, encoding: .utf8)
        let app = directory.appendingPathComponent("Tool.app", isDirectory: true)
        try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
        let unknown = directory.appendingPathComponent("data.unknownkind")
        try "x".write(to: unknown, atomically: true, encoding: .utf8)
        let workspace = RecordingWorkspace()
        let handler = SystemRealtimeOpenFileHandler(workspace: workspace)

        let cases: [(String, OpenFileError)] = [
            ("relative/notes.txt", .invalidPath),
            ("", .invalidPath),
            (directory.appendingPathComponent("missing.txt").path, .notFound),
            (app.path, .application),
            (script.path, .executable),
            (command.path, .executable),
            (unknown.path, .noDefaultApplication),
        ]
        for (path, expected) in cases {
            await #expect(throws: expected) {
                try await handler.openFile(OpenFileArguments(path: path))
            }
        }
        #expect(workspace.opened.isEmpty)
    }

    @Test func aFolderOpens() async throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let workspace = RecordingWorkspace()

        _ = try await SystemRealtimeOpenFileHandler(workspace: workspace)
            .openFile(OpenFileArguments(path: directory.path))

        #expect(workspace.opened == [directory.standardizedFileURL])
    }

    @Test func theExecutorReportsTypedFailures() async throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("notes.txt")
        try "notes".write(to: file, atomically: true, encoding: .utf8)
        let failing = DesktopToolExecutor(
            openFileHandler: SystemRealtimeOpenFileHandler(
                workspace: RecordingWorkspace(failsToOpen: true)
            )
        )
        let context = DesktopToolExecutionContext(resolvedApplications: [])

        #expect(try await failing.execute(
            request: .openFile(OpenFileArguments(path: file.path)),
            context: context
        ) == .openFile(OpenFileResult(
            state: .failed,
            message: "macOS did not verify that the file was opened."
        )))
        #expect(try await failing.execute(
            request: .openFile(OpenFileArguments(path: "notes.txt")),
            context: context
        ) == .openFile(OpenFileResult(
            state: .failed,
            message: "The path must be absolute or start with ~/."
        )))
    }
}

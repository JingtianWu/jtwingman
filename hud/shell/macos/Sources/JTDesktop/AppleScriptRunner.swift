import AppKit
import Foundation

/// One of JT's own AppleScripts. Its source is fixed in JT's code; the values of a call reach it
/// only as the arguments of its `run` handler, never as script text.
public struct FixedAppleScript: Sendable, Equatable {
    public let name: String
    let source: String

    init(name: String, source: String) {
        self.name = name
        self.source = source
    }
}

/// One run of a fixed script.
public enum AppleScriptRun: Sendable, Equatable {
    case exited(status: Int32, output: String, error: String)
    /// The run passed its limit and was stopped.
    case timedOut
    case couldNotStart
}

public protocol AppleScriptRunning: Sendable {
    func run(_ script: FixedAppleScript, arguments: [String]) async -> AppleScriptRun
}

/// The separators JT's scripts print between the records and the fields of their answer, which
/// the user's text doesn't contain.
enum AppleScriptAnswer {
    static let recordSeparator: Character = "\u{1E}"
    static let fieldSeparator: Character = "\u{1F}"

    /// The answer's records, each split into its fields; the last field keeps any separator in
    /// it. osascript ends what it prints with a newline.
    static func records(_ output: String, fields: Int) -> [[String]] {
        var text = output
        if text.hasSuffix("\n") {
            text.removeLast()
        }
        return text.split(separator: recordSeparator, omittingEmptySubsequences: false).map {
            $0.split(separator: fieldSeparator, maxSplits: max(fields - 1, 0), omittingEmptySubsequences: false)
                .map(String.init)
        }
    }

    /// What macOS says when JT may not send the app Apple Events: not permitted (-1743), or it
    /// would have to ask the user (-1744).
    static func isNotPermitted(_ error: String) -> Bool {
        error.contains("-1743") || error.contains("-1744")
    }

    /// A number as AppleScript prints it, whose decimal separator follows the user's locale.
    static func number(_ text: String) -> Double? {
        Double(text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: "."))
    }
}

/// Runs a fixed script with `/usr/bin/osascript`: the script on its standard input, the values as
/// the arguments after `-`, which osascript passes to the script's `run` handler.
public struct OsascriptRunner: AppleScriptRunning {
    /// osascript's limit; also the default time an Apple Event waits.
    public static let limit: Duration = .seconds(120)

    let program: URL
    let limit: Duration

    public init(
        program: URL = URL(fileURLWithPath: "/usr/bin/osascript"),
        limit: Duration = OsascriptRunner.limit
    ) {
        self.program = program
        self.limit = limit
    }

    public func run(_ script: FixedAppleScript, arguments: [String]) async -> AppleScriptRun {
        let process = Process()
        process.executableURL = program
        process.arguments = ["-"] + arguments
        let input = Pipe()
        let output = Pipe()
        let error = Pipe()
        process.standardInput = input
        process.standardOutput = output
        process.standardError = error
        let exit = OnceValue<Int32>()
        process.terminationHandler = { exit.resolve($0.terminationStatus) }
        do {
            try process.run()
        } catch {
            return .couldNotStart
        }
        let printed = OnceValue<Data>()
        let complained = OnceValue<Data>()
        Thread.detachNewThread {
            printed.resolve(output.fileHandleForReading.readDataToEndOfFile())
        }
        Thread.detachNewThread {
            complained.resolve(error.fileHandleForReading.readDataToEndOfFile())
        }
        let writer = input.fileHandleForWriting
        // An osascript that exits before reading its script must not stop the helper.
        _ = fcntl(writer.fileDescriptor, F_SETNOSIGPIPE, 1)
        Thread.detachNewThread {
            try? writer.write(contentsOf: Data(script.source.utf8))
            try? writer.close()
        }
        guard let status = await exit.wait(upTo: limit) else {
            process.terminate()
            return .timedOut
        }
        let out = await printed.wait(upTo: .seconds(1)) ?? Data()
        let err = await complained.wait(upTo: .seconds(1)) ?? Data()
        return .exited(
            status: status,
            output: String(decoding: out, as: UTF8.self),
            error: String(decoding: err, as: UTF8.self)
        )
    }
}

public protocol RunningApplicationChecking: Sendable {
    /// Whether an app with this bundle id is running; asking launches nothing.
    func isRunning(_ bundleID: String) -> Bool
}

public struct WorkspaceRunningApplications: RunningApplicationChecking {
    public init() {}

    public func isRunning(_ bundleID: String) -> Bool {
        NSWorkspace.shared.runningApplications.contains { $0.bundleIdentifier == bundleID }
    }
}

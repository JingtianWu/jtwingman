import ApplicationServices
import CoreGraphics
import Foundation

/// The macOS grants JT's `computer_use` tasks need: the desktop driver, JT's own child, works
/// with JT's Accessibility and Screen Recording. JT asks for those missing when such a task
/// starts; the task itself waits for them before its first step. Screen context
/// (`realtime.screen_context`) needs Screen Recording too: JT asks for it when the settings turn
/// screen context on, and when a voice session starts with it on; the desktop helper that
/// captures never asks.
enum ComputerUseGrant: CaseIterable, Equatable {
    case accessibility
    case screenRecording
}

struct ComputerUseGrants {
    var isGranted: (ComputerUseGrant) -> Bool = { grant in
        switch grant {
        case .accessibility: AXIsProcessTrusted()
        case .screenRecording: CGPreflightScreenCaptureAccess()
        }
    }
    var request: (ComputerUseGrant) -> Void = { grant in
        switch grant {
        case .accessibility:
            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        case .screenRecording:
            _ = CGRequestScreenCaptureAccess()
        }
    }
    /// Tasks already asked for, so each asks at most once.
    private(set) var askedFor: Set<String> = []
    /// The page's requests that turn screen context on, by id, until the backend answers them.
    private var screenContextWrites: Set<String> = []

    /// Asks macOS for the grants still missing when `line` from the backend first shows a
    /// `computer_use` task, or answers the page's request that turned screen context on; what it
    /// asked for.
    @discardableResult
    mutating func observe(_ line: String) -> [ComputerUseGrant] {
        if !screenContextWrites.isEmpty, !line.contains("\"method\""), let answered = Self.answer(in: line),
           screenContextWrites.remove(answered.id) != nil
        {
            return answered.succeeded ? askForScreenRecording() : []
        }
        guard line.contains("\"delegation/updated\""),
              let task = Self.computerUseTask(in: line),
              askedFor.insert(task).inserted
        else { return [] }
        let missing = ComputerUseGrant.allCases.filter { !isGranted($0) }
        missing.forEach(request)
        return missing
    }

    /// Notes a request from the page that turns screen context on; Screen Recording is asked for
    /// once the backend has written it.
    mutating func observePageRequest(_ line: String) {
        guard line.contains("realtime.screen_context"), let id = Self.screenContextTurnedOn(by: line)
        else { return }
        screenContextWrites.insert(id)
    }

    /// A voice session is starting on the settings `config`: Screen Recording is asked for when
    /// screen context is on and it is missing; what it asked for.
    @discardableResult
    func voiceStarting(config: [String: Any]?) -> [ComputerUseGrant] {
        guard (config?["realtime"] as? [String: Any])?["screen_context"] as? Bool == true else { return [] }
        return askForScreenRecording()
    }

    private func askForScreenRecording() -> [ComputerUseGrant] {
        guard !isGranted(.screenRecording) else { return [] }
        request(.screenRecording)
        return [.screenRecording]
    }

    /// The id of a `config/batchWrite` request whose edits set `realtime.screen_context` to true.
    static func screenContextTurnedOn(by line: String) -> String? {
        guard let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
              message["method"] as? String == "config/batchWrite",
              let id = message["id"].map({ "\($0)" }),
              let edits = (message["params"] as? [String: Any])?["edits"] as? [[String: Any]],
              edits.contains(where: {
                  $0["keyPath"] as? String == "realtime.screen_context" && $0["value"] as? Bool == true
              })
        else { return nil }
        return id
    }

    /// The id of the request a backend response answers, and whether it succeeded.
    private static func answer(in line: String) -> (id: String, succeeded: Bool)? {
        guard let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
              message["method"] == nil,
              let id = message["id"].map({ "\($0)" })
        else { return nil }
        return (id, message["error"] == nil && message["result"] != nil)
    }

    /// The id of the `computer_use` delegation a backend notification reports, if any.
    static func computerUseTask(in line: String) -> String? {
        guard let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
              message["method"] as? String == "delegation/updated",
              let delegation = (message["params"] as? [String: Any])?["delegation"] as? [String: Any],
              delegation["executor"] as? String == "computer_use"
        else { return nil }
        return delegation["id"] as? String
    }
}

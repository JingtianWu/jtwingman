import AppKit
import Security
import WebKit

/// The user's own presses in JT's window: the mouse button, or Return or Space on a button. One
/// that another program made up, as an agent driving the Mac would, names that program as its
/// source; the trackpad, the mouse and the keyboard name none.
@MainActor
final class UserPresses {
    /// How long after a press the page may still be acting on it.
    static let freshness: TimeInterval = 2

    private let now: () -> TimeInterval
    private var pressedAt: TimeInterval?
    private var monitor: Any?

    init(now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        self.now = now
    }

    /// Follows the presses in the window `view` is in.
    func follow(_ view: NSView) {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseUp, .keyDown]) { [weak self, weak view] event in
            MainActor.assumeIsolated {
                if let self, let window = view?.window, event.window === window { self.note(event) }
            }
            return event
        }
    }

    deinit { if let monitor { NSEvent.removeMonitor(monitor) } }

    func note(_ event: NSEvent) {
        let returnKey: UInt16 = 36, space: UInt16 = 49, enter: UInt16 = 76
        if event.type == .keyDown, event.isARepeat || ![returnKey, space, enter].contains(event.keyCode) { return }
        // A made-up press also takes back a real one just before it.
        guard Self.isTheUsers(event) else { return pressedAt = nil }
        // The second click of a double click may land on what took the place of the one it meant.
        if event.type == .leftMouseUp, event.clickCount > 1 { return }
        pressedAt = now()
    }

    static func isTheUsers(_ event: NSEvent) -> Bool {
        event.cgEvent?.getIntegerValueField(.eventSourceUnixProcessID) == 0
    }

    /// Whether the user just pressed something. Each press counts once.
    func take() -> Bool {
        defer { pressedAt = nil }
        return pressedAt.map { now() - $0 <= Self.freshness } ?? false
    }
}

/// What the page may ask of the backend over JT.app's connection, which acts for the user. A message
/// goes on only right after the user pressed something in JT's window, unless it is known to grant
/// nothing (`needsPress`) or starts a conversation in a mode the user already chose. Only JT's own
/// page is heard, never a document shown inside it.
@MainActor
final class PageGate {
    enum Verdict: Equatable {
        case pass
        /// Not sent: the line tells the page why.
        case refused(String)
        /// Not JT's page: nothing is sent, and nobody is told.
        case ignored
    }

    static let why = "Press the button yourself, or tell JT your answer."

    private let page: URL
    private let presses: UserPresses
    /// The modes the user chose: those a press gave a conversation, and the one in the settings.
    private var chosen: Set<PermissionSettings> = []
    /// The page's requests for the settings the backend has not answered yet.
    private var settingsReads: Set<String> = []

    init(page: URL, presses: UserPresses) {
        self.page = page
        self.presses = presses
    }

    /// Whether the page shown is JT's own, so that its connection may act for the user: JT.app shows
    /// the page it carries. The environment can name another for development (`JT_PAGE`), which the
    /// signed JT.app then shows over the relay, where nothing it sends counts as the user's.
    nonisolated static func pageIsJts(carried: Bool, signed: Bool = isTeamSigned()) -> Bool { carried || !signed }

    /// Whether a team signed this process, as JT.app's is and a development build's is not.
    nonisolated static func isTeamSigned() -> Bool {
        var code: SecCode?
        var file: SecStaticCode?
        var information: CFDictionary?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              SecCodeCopyStaticCode(code, [], &file) == errSecSuccess, let file,
              SecCodeCopySigningInformation(file, SecCSFlags(rawValue: kSecCSSigningInformation), &information)
                  == errSecSuccess
        else { return true }
        return (information as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] != nil
    }

    func verdict(on message: [String: Any]?, from frame: WKFrameInfo) -> Verdict {
        verdict(on: message, fromThePage: frame.isMainFrame
            && HudExternalLinks.isTrustedSource(frame.request.url, page: page))
    }

    func verdict(on message: [String: Any]?, fromThePage: Bool) -> Verdict {
        guard fromThePage, let message else { return .ignored }
        let params = message["params"] as? [String: Any] ?? [:]
        let mode = PermissionSettings(params)
        switch message["method"] as? String {
        case "thread/start" where chosen.contains(mode) || mode.isShortOfFullAccess:
            if Self.isPlain(params, besides: PermissionSettings.keys) { return .pass }
        case "config/read" where params.isEmpty:
            if let id = message["id"] { settingsReads.insert("\(id)") }
        default: break
        }
        if !Self.needsPress(message) { return .pass }
        if presses.take() {
            if message["method"] as? String == "thread/settings/update" { chosen.insert(mode) }
            return .pass
        }
        // A refused answer still waits, so the page shows its request again.
        let reply: [String: Any] = message["method"] == nil
            ? ["method": "jt/answerRefused", "params": ["requestId": message["id"] ?? NSNull(), "message": Self.why]]
            : ["id": message["id"] ?? NSNull(), "error": ["code": -32600, "message": Self.why]]
        guard let data = try? JSONSerialization.data(withJSONObject: reply) else { return .ignored }
        return .refused(String(decoding: data, as: UTF8.self))
    }

    /// Learns the mode in the user's settings from a line of the backend's.
    func heard(_ line: String) {
        guard !settingsReads.isEmpty, !line.contains("\"method\""),
              let reply = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
              let id = reply["id"], settingsReads.remove("\(id)") != nil,
              let config = (reply["result"] as? [String: Any])?["config"] as? [String: Any]
        else { return }
        chosen.insert(PermissionSettings(config: config))
    }

    /// Whether `message` needs a press of the user's: everything does but what is listed here, which
    /// the page also sends on its own and which grants nothing. The backend takes fewer still from
    /// anyone but JT.app (`codex-rs/app-server/src/user_authority.rs`). What the user typed is
    /// among the listed, since it may go out later, once voice is back.
    static func needsPress(_ message: [String: Any]) -> Bool {
        guard let method = message["method"] as? String else {
            return message["result"].map { !refuses($0) } ?? false
        }
        let params = message["params"] as? [String: Any] ?? [:]
        switch method {
        case "initialize", "initialized", "environment/info",
             "thread/list", "thread/search", "thread/timeline/list", "thread/unsubscribe",
             "thread/archive", "thread/unarchive", "thread/delete", "thread/name/set", "thread/metadata/update",
             "thread/voice/attachmentLimits", "thread/voice/appendText", "turn/interrupt",
             "config/read", "model/list", "modelProvider/list", "account/read", "account/login/cancel",
             "delegation/list", "delegation/read",
             "notice/list", "notice/read", "notice/dismiss", "notice/snooze",
             "pause/read", "schedule/list", "usage/report":
            return false
        case "thread/resume", "thread/settings/update":
            return !isPlain(params)
        case "pause/set":
            return params["paused"] as? Bool != true
        case "delegation/control":
            return !["pause", "stop", "take"].contains(params["action"] as? String)
        default:
            return true
        }
    }

    /// Whether `message` carries the user's click on an answer or a control: an answer to a request
    /// or question, or a control of a task or of everything. JT's voice stops for it as for a typed
    /// message. Any other click, such as one in the mailbox or the settings, leaves JT talking.
    static func answersOrDirectsJT(_ message: [String: Any]) -> Bool {
        switch message["method"] as? String {
        case "delegation/respond", "delegation/control", "pause/set": true
        // The page answers the backend's own requests, which are the approvals and questions.
        case nil: message["result"] != nil
        default: false
        }
    }

    /// Whether a conversation is started, resumed or changed with nothing but a model, and JT's
    /// folder for one it opens; `besides` names what else was looked at.
    private static func isPlain(_ params: [String: Any], besides: [String] = []) -> Bool {
        let plain = ["threadId", "model", "modelProvider", "effort"] + besides
        return params.allSatisfy { key, value in
            value is NSNull || plain.contains(key)
                || key == "cwd" && (value as? String).map(isJtsFolder) == true
        }
    }

    /// JT works in the home folder (`BackendFolders.working`).
    private static func isJtsFolder(_ path: String) -> Bool {
        let home = FileManager.default.homeDirectoryForCurrentUser
        return URL(fileURLWithPath: path).resolvingSymlinksInPath() == home.resolvingSymlinksInPath()
    }

    /// Whether `result` plainly refuses what the backend asked: a declined approval, no permissions,
    /// no answers.
    private static func refuses(_ result: Any) -> Bool {
        guard let result = result as? [String: Any] else { return false }
        let no: [String?] = ["decline", "cancel"]
        if result["decision"] != nil { return no.contains(result["decision"] as? String) }
        if result["action"] != nil { return no.contains(result["action"] as? String) }
        return ["permissions", "answers"].contains { (result[$0] as? [String: Any])?.isEmpty == true }
    }
}

/// The settings a conversation's mode stands for (`hud/web/src/conversations/permission-modes.ts`).
struct PermissionSettings: Hashable {
    static let keys = ["approvalPolicy", "approvalsReviewer", "permissions"]

    private let approvalPolicy: String
    private let approvalsReviewer: String
    private let permissions: String

    /// Those a request names.
    init(_ params: [String: Any]) {
        approvalPolicy = Self.text(params["approvalPolicy"]) ?? ""
        approvalsReviewer = Self.text(params["approvalsReviewer"]) ?? ""
        permissions = Self.text(params["permissions"]) ?? ""
    }

    /// Those new conversations take from the settings, as the page reads them
    /// (`configuredPermissions`).
    init(config: [String: Any]) {
        let policy = Self.text(config["approval_policy"]), reviewer = Self.text(config["approvals_reviewer"])
        let sandbox = Self.text(config["sandbox_mode"]), profile = Self.text(config["default_permissions"])
        let unset = policy == nil && reviewer == nil && sandbox == nil && profile == nil
        approvalPolicy = policy ?? (unset ? "never" : "on-request")
        approvalsReviewer = reviewer ?? "user"
        permissions = profile ?? (unset ? ":danger-full-access"
            : sandbox == "workspace-write" ? ":workspace" : ":\(sandbox ?? "read-only")")
    }

    /// Asks before anything beyond JT's own sandbox.
    var isShortOfFullAccess: Bool {
        approvalPolicy == "on-request" && [":read-only", ":workspace"].contains(permissions)
    }

    private static func text(_ value: Any?) -> String? {
        guard let value, !(value is NSNull) else { return nil }
        if let text = value as? String { return text }
        return (try? JSONSerialization.data(withJSONObject: value, options: .sortedKeys))
            .map { String(decoding: $0, as: UTF8.self) }
    }
}

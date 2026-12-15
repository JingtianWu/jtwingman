import Foundation

public enum NotesAction: String, Codable, CaseIterable, Sendable {
    case list
    case listFolders = "list_folders"
    case search
    case read
    case create
    case append
    case edit
    case move
    case delete
    case confirm
}

public struct NotesArguments: Sendable, Equatable, Codable {
    public let action: NotesAction
    public let id: String?
    public let title: String?
    public let folder: String?
    public let text: String?
    public let query: String?
    public let proposalID: String?

    public init(
        action: NotesAction,
        id: String? = nil,
        title: String? = nil,
        folder: String? = nil,
        text: String? = nil,
        query: String? = nil,
        proposalID: String? = nil
    ) {
        self.action = action
        self.id = id
        self.title = title
        self.folder = folder
        self.text = text
        self.query = query
        self.proposalID = proposalID
    }

    enum CodingKeys: String, CodingKey {
        case action
        case id
        case title
        case folder
        case text
        case query
        case proposalID = "proposal_id"
    }

    static let argumentNames: Set<String> = ["action", "id", "title", "folder", "text", "query", "proposal_id"]

    public static let jsonSchema: JSONValue = .object([
        "type": .string("object"),
        "properties": .object([
            "action": .object([
                "type": .string("string"),
                "enum": .array(NotesAction.allCases.map { .string($0.rawValue) }),
                "description": .string("list, search or read notes, or list_folders; create a note or append to one; edit, move or delete one, which only proposes it; confirm a proposal once the user agreed."),
            ]),
            "id": .object([
                "type": .string("string"),
                "description": .string("For read, append, edit, move and delete: the note's id."),
            ]),
            "title": .object([
                "type": .string("string"),
                "description": .string("For append, when no id is given: the note's title."),
            ]),
            "folder": .object([
                "type": .string("string"),
                "description": .string("A folder's name: for list, the folder to list; for create, where the note goes, Notes' default folder when omitted; for append, where to find the title; for move, where the note goes, made when missing."),
            ]),
            "text": .object([
                "type": .string("string"),
                "description": .string("For create, append and edit: plain text. A note's first line is its title; edit replaces the whole text."),
            ]),
            "query": .object([
                "type": .string("string"),
                "description": .string("For search: words in the note's title or text."),
            ]),
            "proposal_id": .object([
                "type": .string("string"),
                "description": .string("For confirm: the proposal_id edit, move or delete returned."),
            ]),
        ]),
        "required": .array([.string("action")]),
        "additionalProperties": .bool(false),
    ])
}

public enum NotesResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed

    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

public struct NotePayload: Sendable, Equatable, Codable {
    public let id: String
    public let title: String
    public let folder: String?
    /// For read: the note's text.
    public let text: String?

    public init(id: String, title: String, folder: String?, text: String? = nil) {
        self.id = id
        self.title = title
        self.folder = folder
        self.text = text
    }
}

public struct NoteFolderPayload: Sendable, Equatable, Codable {
    public let name: String
    public let parent: String?
}

public struct NotesResult: Sendable, Equatable, Codable {
    public let state: NotesResultState
    public let message: String
    public let notes: [NotePayload]?
    public let folders: [NoteFolderPayload]?
    public let proposalID: String?

    public init(
        state: NotesResultState,
        message: String,
        notes: [NotePayload]? = nil,
        folders: [NoteFolderPayload]? = nil,
        proposalID: String? = nil
    ) {
        self.state = state
        self.message = message
        self.notes = notes
        self.folders = folders
        self.proposalID = proposalID
    }

    enum CodingKeys: String, CodingKey {
        case state
        case message
        case notes
        case folders
        case proposalID = "proposal_id"
    }
}

public protocol NotesHandling: Sendable {
    func handle(_ arguments: NotesArguments) async -> NotesResult
}

/// A change to a note that waits for the user's yes.
enum NoteProposal: Sendable, Equatable {
    case edit(id: String, text: String)
    case move(id: String, folder: String)
    case delete(id: String)
}

/// The proposals made and not yet confirmed, by proposal id. Each is confirmed at most once.
actor NoteProposals {
    private var open: [String: NoteProposal] = [:]

    func put(_ proposal: NoteProposal) -> String {
        let id = UUID().uuidString
        open[id] = proposal
        return id
    }

    func take(_ id: String) -> NoteProposal? {
        open.removeValue(forKey: id)
    }
}

/// The user's Notes through JT's fixed scripts. Creating and appending change a note at once;
/// editing, moving and deleting return a proposal, carried out by `confirm`. Note titles, text
/// and folder names are the user's data; the backend marks them as untrusted, and no message
/// here quotes them.
public struct NotesHandler: NotesHandling {
    private let scripts: any AppleScriptRunning
    private let proposals = NoteProposals()

    public init(scripts: any AppleScriptRunning = OsascriptRunner()) {
        self.scripts = scripts
    }

    public func handle(_ arguments: NotesArguments) async -> NotesResult {
        switch arguments.action {
        case .list:
            return await run(NotesScripts.list, [arguments.folder ?? ""]) { records in
                let notes = Self.notes(records)
                return Self.done(notes.isEmpty ? "No notes." : Self.count(notes.count, "note"), notes: notes)
            }
        case .listFolders:
            return await run(NotesScripts.listFolders, []) { records in
                let folders = records.compactMap { fields -> NoteFolderPayload? in
                    guard fields.count >= 2 else { return nil }
                    return NoteFolderPayload(name: fields[0], parent: fields[1].isEmpty ? nil : fields[1])
                }
                return NotesResult(state: .completed, message: Self.count(folders.count, "folder"), folders: folders)
            }
        case .search:
            guard let query = Self.given(arguments.query) else { return Self.needs("search", "query") }
            return await run(NotesScripts.search, [query]) { records in
                let notes = Self.notes(records)
                return Self.done(notes.isEmpty ? "No notes match." : Self.count(notes.count, "note"), notes: notes)
            }
        case .read:
            guard let id = Self.given(arguments.id) else { return Self.needs("read", "id") }
            return await read(id) { note, _ in Self.done("Read the note.", notes: [note]) }
        case .create:
            guard let text = Self.given(arguments.text) else { return Self.needs("create", "text") }
            return await run(NotesScripts.create, [NotesScripts.body(text), arguments.folder ?? ""]) { records in
                Self.done("Created the note.", notes: Self.notes(records))
            }
        case .append:
            guard let text = Self.given(arguments.text) else { return Self.needs("append", "text") }
            let id = Self.given(arguments.id)
            let title = Self.given(arguments.title)
            guard id != nil || title != nil else { return Self.needs("append", "an id or a title") }
            return await run(
                NotesScripts.append,
                [id ?? "", id == nil ? title ?? "" : "", id == nil ? arguments.folder ?? "" : "", NotesScripts.body(text)]
            ) { records in
                Self.done("Added the text to the end of the note.", notes: Self.notes(records))
            }
        case .edit:
            guard let id = Self.given(arguments.id) else { return Self.needs("edit", "id") }
            guard let text = Self.given(arguments.text) else { return Self.needs("edit", "text") }
            return await propose(.edit(id: id, text: text))
        case .move:
            guard let id = Self.given(arguments.id) else { return Self.needs("move", "id") }
            guard let folder = Self.given(arguments.folder) else { return Self.needs("move", "folder") }
            return await propose(.move(id: id, folder: folder))
        case .delete:
            guard let id = Self.given(arguments.id) else { return Self.needs("delete", "id") }
            return await propose(.delete(id: id))
        case .confirm:
            guard let proposalID = Self.given(arguments.proposalID) else { return Self.needs("confirm", "proposal_id") }
            guard let proposal = await proposals.take(proposalID) else {
                return Self.failed("No proposal has that id: make the request again.")
            }
            return await carryOut(proposal)
        }
    }

    /// Reads the note, so a proposal names a note that exists and that the change can keep;
    /// nothing changes until `confirm`.
    private func propose(_ proposal: NoteProposal) async -> NotesResult {
        let (id, rewrites, what): (String, Bool, String) = switch proposal {
        case .edit(let id, _): (id, true, "replace this note's text")
        case .move(let id, _): (id, true, "move this note to that folder")
        case .delete(let id): (id, false, "delete this note")
        }
        return await read(id) { note, attachments in
            if rewrites && attachments > 0 {
                return Self.failed(Self.attachmentsMessage)
            }
            return NotesResult(
                state: .completed,
                message: "Nothing has changed yet. Ask the user whether to \(what), and confirm with this proposal_id only after they agree.",
                notes: [NotePayload(id: note.id, title: note.title, folder: note.folder)],
                proposalID: await proposals.put(proposal)
            )
        }
    }

    private func carryOut(_ proposal: NoteProposal) async -> NotesResult {
        switch proposal {
        case .edit(let id, let text):
            return await run(NotesScripts.edit, [id, NotesScripts.body(text)]) { records in
                Self.done("Replaced the note's text.", notes: Self.notes(records))
            }
        case .move(let id, let folder):
            return await run(NotesScripts.move, [id, folder]) { records in
                Self.done("Moved the note; it has a new id.", notes: Self.notes(records))
            }
        case .delete(let id):
            return await run(NotesScripts.delete, [id]) { records in
                Self.done("Deleted the note.", notes: Self.notes(records))
            }
        }
    }

    private func read(
        _ id: String,
        then answer: @Sendable (NotePayload, Int) async -> NotesResult
    ) async -> NotesResult {
        await run(NotesScripts.read, [id], fields: 5) { records in
            guard let fields = records.first, fields.count == 5 else {
                return Self.failed(Self.unreadable)
            }
            let note = NotePayload(
                id: fields[0],
                title: fields[1],
                folder: fields[2].isEmpty ? nil : fields[2],
                text: fields[4]
            )
            return await answer(note, Int(fields[3]) ?? 0)
        }
    }

    /// Runs a script and turns its status into a result; `ok` hands the records to `answer`.
    private func run(
        _ script: FixedAppleScript,
        _ values: [String],
        fields: Int = 3,
        answer: @Sendable ([[String]]) async -> NotesResult
    ) async -> NotesResult {
        switch await scripts.run(script, arguments: values) {
        case .exited(status: 0, let output, _):
            var records = AppleScriptAnswer.records(output, fields: fields)
            let status = records.isEmpty ? "" : records.removeFirst().first ?? ""
            switch status {
            case "ok":
                return await answer(records)
            case "missing-note":
                return Self.failed("No note matches: list or search the notes for its id.")
            case "missing-folder":
                return Self.failed("No folder has that name: list_folders gives them.")
            case "ambiguous":
                return NotesResult(
                    state: .failed,
                    message: "More than one note has that title: append by id, from these.",
                    notes: Self.notes(records)
                )
            case "has-attachments":
                return Self.failed(Self.attachmentsMessage)
            default:
                return Self.failed(Self.unreadable)
            }
        case .exited(_, _, let error):
            if AppleScriptAnswer.isNotPermitted(error) {
                return Self.failed("JT isn't allowed to control Notes. The user can allow it in System Settings, Privacy & Security, Automation.")
            }
            return Self.failed("Notes could not do that.")
        case .timedOut:
            return Self.failed("Notes didn't answer in time.")
        case .couldNotStart:
            return Self.failed("Notes could not be reached.")
        }
    }

    private static let attachmentsMessage =
        "This note has images or attachments, which JT can't keep when it changes a note's text, so it was left as it was."

    private static let unreadable = "Notes gave an answer JT couldn't read."

    /// Each note once, in the order Notes gave them.
    private static func notes(_ records: [[String]]) -> [NotePayload] {
        var seen: Set<String> = []
        return records.compactMap { fields in
            guard fields.count >= 3, seen.insert(fields[0]).inserted else { return nil }
            return NotePayload(id: fields[0], title: fields[1], folder: fields[2].isEmpty ? nil : fields[2])
        }
    }

    private static func given(_ value: String?) -> String? {
        guard let value, !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return value
    }

    private static func needs(_ action: String, _ what: String) -> NotesResult {
        failed("\(action) needs \(what).")
    }

    private static func done(_ message: String, notes: [NotePayload]) -> NotesResult {
        NotesResult(state: .completed, message: message, notes: notes)
    }

    private static func failed(_ message: String) -> NotesResult {
        NotesResult(state: .failed, message: message)
    }

    private static func count(_ count: Int, _ noun: String) -> String {
        "\(count) \(noun)\(count == 1 ? "" : "s")."
    }
}

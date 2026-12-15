import Foundation

public enum RemindersAction: String, Codable, CaseIterable, Sendable {
    case list
    case add
    case edit
    case complete
    case delete
    case listLists = "list_lists"
    case createList = "create_list"
    case renameList = "rename_list"
    case deleteList = "delete_list"
}

public struct RemindersArguments: Sendable, Equatable, Codable {
    public let action: RemindersAction
    public let filter: ReminderFilter?
    public let limit: Int?
    public let listID: String?
    public let listName: String?
    public let id: String?
    public let ids: [String]?
    public let title: String?
    public let notes: String?
    public let due: String?
    public let clearDue: Bool?
    public let alarm: String?
    public let clearAlarm: Bool?
    public let priority: ReminderPriority?
    public let completed: Bool?
    public let newName: String?

    public init(
        action: RemindersAction,
        filter: ReminderFilter? = nil,
        limit: Int? = nil,
        listID: String? = nil,
        listName: String? = nil,
        id: String? = nil,
        ids: [String]? = nil,
        title: String? = nil,
        notes: String? = nil,
        due: String? = nil,
        clearDue: Bool? = nil,
        alarm: String? = nil,
        clearAlarm: Bool? = nil,
        priority: ReminderPriority? = nil,
        completed: Bool? = nil,
        newName: String? = nil
    ) {
        self.action = action
        self.filter = filter
        self.limit = limit
        self.listID = listID
        self.listName = listName
        self.id = id
        self.ids = ids
        self.title = title
        self.notes = notes
        self.due = due
        self.clearDue = clearDue
        self.alarm = alarm
        self.clearAlarm = clearAlarm
        self.priority = priority
        self.completed = completed
        self.newName = newName
    }

    enum CodingKeys: String, CodingKey {
        case action
        case filter
        case limit
        case listID = "list_id"
        case listName = "list_name"
        case id
        case ids
        case title
        case notes
        case due
        case clearDue = "clear_due"
        case alarm
        case clearAlarm = "clear_alarm"
        case priority
        case completed
        case newName = "new_name"
    }

    static let argumentNames: Set<String> = [
        "action", "filter", "limit", "list_id", "list_name", "id", "ids", "title", "notes",
        "due", "clear_due", "alarm", "clear_alarm", "priority", "completed", "new_name",
    ]

    public static let jsonSchema: JSONValue = .object([
        "type": .string("object"),
        "properties": .object([
            "action": .object([
                "type": .string("string"),
                "enum": .array(RemindersAction.allCases.map { .string($0.rawValue) }),
                "description": .string("list, add, edit, complete or delete reminders; list_lists, create_list, rename_list or delete_list for the lists."),
            ]),
            "filter": .object([
                "type": .string("string"),
                "enum": .array(ReminderFilter.allCases.map { .string($0.rawValue) }),
                "description": .string("For list: which reminders; today includes overdue ones, and open when omitted."),
            ]),
            "limit": .object([
                "type": .string("integer"),
                "minimum": .integer(1),
                "maximum": .integer(RemindersService.maximumLimit),
                "description": .string("For list: most reminders to give, soonest due first; 50 when omitted."),
            ]),
            "list_id": .object([
                "type": .string("string"),
                "description": .string("A list's id, or its first characters: the list to read, add to, move to, rename or delete."),
            ]),
            "list_name": .object([
                "type": .string("string"),
                "description": .string("A list's name, when no list_id is given; add uses the default list when neither is given."),
            ]),
            "id": .object([
                "type": .string("string"),
                "description": .string("For edit: the reminder's id, or its first characters."),
            ]),
            "ids": .object([
                "type": .string("array"),
                "items": .object(["type": .string("string")]),
                "description": .string("For complete and delete: the reminders' ids, or their first characters."),
            ]),
            "title": .object([
                "type": .string("string"),
                "description": .string("For add and edit: the reminder's title."),
            ]),
            "notes": .object([
                "type": .string("string"),
                "description": .string("For add and edit: the reminder's notes."),
            ]),
            "due": .object([
                "type": .string("string"),
                "description": .string("For add and edit: the due date, as ISO 8601 with a time, or YYYY-MM-DD, today or tomorrow for a day. A due time on a new reminder also sets its alert."),
            ]),
            "clear_due": .object([
                "type": .string("boolean"),
                "description": .string("For edit: remove the due date."),
            ]),
            "alarm": .object([
                "type": .string("string"),
                "description": .string("For add and edit: when to alert, as ISO 8601."),
            ]),
            "clear_alarm": .object([
                "type": .string("boolean"),
                "description": .string("For edit: remove the dated alert."),
            ]),
            "priority": .object([
                "type": .string("string"),
                "enum": .array(ReminderPriority.allCases.map { .string($0.rawValue) }),
                "description": .string("For add and edit."),
            ]),
            "completed": .object([
                "type": .string("boolean"),
                "description": .string("For edit: mark the reminder complete or not."),
            ]),
            "new_name": .object([
                "type": .string("string"),
                "description": .string("For rename_list: the list's new name. create_list takes the name in list_name."),
            ]),
        ]),
        "required": .array([.string("action")]),
        "additionalProperties": .bool(false),
    ])
}

public enum RemindersResultState: String, CaseIterable, Sendable, Equatable, Codable {
    case completed
    case failed

    var disposition: ToolResultDisposition {
        self == .completed ? .completedOrStarted : .failed
    }
}

/// A reminder as the model sees it: due is a day (YYYY-MM-DD) or a time with its offset.
public struct ReminderPayload: Sendable, Equatable, Codable {
    public let id: String
    public let title: String
    public let notes: String?
    public let due: String?
    public let alarm: String?
    public let priority: ReminderPriority
    public let completed: Bool
    public let listID: String
    public let listName: String

    enum CodingKeys: String, CodingKey {
        case id
        case title
        case notes
        case due
        case alarm
        case priority
        case completed
        case listID = "list_id"
        case listName = "list_name"
    }
}

public struct ReminderListPayload: Sendable, Equatable, Codable {
    public let id: String
    public let title: String
    public let openCount: Int?
    public let overdueCount: Int?

    enum CodingKeys: String, CodingKey {
        case id
        case title
        case openCount = "open_count"
        case overdueCount = "overdue_count"
    }
}

public struct RemindersResult: Sendable, Equatable, Codable {
    public let state: RemindersResultState
    public let message: String
    public let reminders: [ReminderPayload]?
    public let lists: [ReminderListPayload]?

    public init(
        state: RemindersResultState,
        message: String,
        reminders: [ReminderPayload]? = nil,
        lists: [ReminderListPayload]? = nil
    ) {
        self.state = state
        self.message = message
        self.reminders = reminders
        self.lists = lists
    }
}

public protocol RemindersHandling: Sendable {
    func handle(_ arguments: RemindersArguments) async -> RemindersResult
}

/// Turns a `reminders` call into the service's action and its result for the model. Reminder
/// and list text is the user's data; the backend marks it as untrusted.
public struct RemindersHandler: RemindersHandling {
    private let service: RemindersService
    private let timeZone: TimeZone

    public init(service: RemindersService = RemindersService(), timeZone: TimeZone = .current) {
        self.service = service
        self.timeZone = timeZone
    }

    public func handle(_ arguments: RemindersArguments) async -> RemindersResult {
        do {
            return try await perform(arguments)
        } catch let error as RemindersError {
            if case .ambiguousList(_, let matches) = error {
                return RemindersResult(
                    state: .failed,
                    message: error.message,
                    lists: matches.map { ReminderListPayload(id: $0.id, title: $0.title, openCount: nil, overdueCount: nil) }
                )
            }
            return RemindersResult(state: .failed, message: error.message)
        } catch {
            return RemindersResult(
                state: .failed,
                message: "Reminders could not do that: \(error.localizedDescription)"
            )
        }
    }

    private func perform(_ arguments: RemindersArguments) async throws -> RemindersResult {
        switch arguments.action {
        case .list:
            let reminders = try await service.list(
                filter: arguments.filter,
                limit: arguments.limit,
                listID: arguments.listID,
                listName: arguments.listName
            )
            return done(
                reminders.isEmpty ? "No reminders match." : "\(count(reminders.count, "reminder")).",
                reminders: reminders
            )
        case .add:
            let reminder = try await service.add(
                title: arguments.title,
                notes: arguments.notes,
                due: arguments.due,
                alarm: arguments.alarm,
                priority: arguments.priority,
                listID: arguments.listID,
                listName: arguments.listName
            )
            return done("Added the reminder.", reminders: [reminder])
        case .edit:
            let reminder = try await service.edit(
                id: arguments.id,
                RemindersService.Edit(
                    title: arguments.title,
                    notes: arguments.notes,
                    due: arguments.due,
                    clearDue: arguments.clearDue ?? false,
                    alarm: arguments.alarm,
                    clearAlarm: arguments.clearAlarm ?? false,
                    priority: arguments.priority,
                    listID: arguments.listID,
                    listName: arguments.listName,
                    completed: arguments.completed
                )
            )
            return done("Changed the reminder.", reminders: [reminder])
        case .complete:
            let reminders = try await service.complete(ids: arguments.ids)
            return done("Marked \(count(reminders.count, "reminder")) complete.", reminders: reminders)
        case .delete:
            let deleted = try await service.delete(ids: arguments.ids)
            return RemindersResult(state: .completed, message: "Deleted \(count(deleted, "reminder")).")
        case .listLists:
            let summaries = try await service.lists()
            return RemindersResult(
                state: .completed,
                message: "\(count(summaries.count, "list")).",
                lists: summaries.map {
                    ReminderListPayload(
                        id: $0.list.id,
                        title: $0.list.title,
                        openCount: $0.openCount,
                        overdueCount: $0.overdueCount
                    )
                }
            )
        case .createList:
            let (list, created) = try await service.createList(name: arguments.listName)
            return RemindersResult(
                state: .completed,
                message: created ? "Created the list." : "A list by that name already exists.",
                lists: [payload(list)]
            )
        case .renameList:
            let list = try await service.renameList(
                listID: arguments.listID,
                listName: arguments.listName,
                newName: arguments.newName
            )
            return RemindersResult(state: .completed, message: "Renamed the list.", lists: [payload(list)])
        case .deleteList:
            let list = try await service.deleteList(listID: arguments.listID, listName: arguments.listName)
            return RemindersResult(state: .completed, message: "Deleted the list.", lists: [payload(list)])
        }
    }

    private func done(_ message: String, reminders: [ReminderItem]) -> RemindersResult {
        RemindersResult(state: .completed, message: message, reminders: reminders.map(payload))
    }

    private func payload(_ list: ReminderList) -> ReminderListPayload {
        ReminderListPayload(id: list.id, title: list.title, openCount: nil, overdueCount: nil)
    }

    func payload(_ reminder: ReminderItem) -> ReminderPayload {
        ReminderPayload(
            id: reminder.id,
            title: reminder.title,
            notes: reminder.notes?.isEmpty == false ? reminder.notes : nil,
            due: reminder.dueDate.map { format($0, dayOnly: reminder.dueDateIsAllDay) },
            alarm: reminder.alarmDate.map { format($0, dayOnly: false) },
            priority: reminder.priority,
            completed: reminder.isCompleted,
            listID: reminder.listID,
            listName: reminder.listName
        )
    }

    private func format(_ date: Date, dayOnly: Bool) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.timeZone = timeZone
        formatter.formatOptions = dayOnly ? [.withFullDate] : [.withInternetDateTime]
        return formatter.string(from: date)
    }

    private func count(_ count: Int, _ noun: String) -> String {
        "\(count) \(noun)\(count == 1 ? "" : "s")"
    }
}

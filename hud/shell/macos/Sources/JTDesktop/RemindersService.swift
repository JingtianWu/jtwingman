import Foundation

// MARK: - The user's reminders and lists

public enum ReminderPriority: String, Codable, CaseIterable, Sendable {
    case none
    case low
    case medium
    case high

    public init(eventKitValue: Int) {
        switch eventKitValue {
        case 1...4: self = .high
        case 5: self = .medium
        case 6...9: self = .low
        default: self = .none
        }
    }

    public var eventKitValue: Int {
        switch self {
        case .none: 0
        case .high: 1
        case .medium: 5
        case .low: 9
        }
    }
}

public struct ReminderList: Sendable, Equatable {
    public let id: String
    public let title: String

    public init(id: String, title: String) {
        self.id = id
        self.title = title
    }
}

public struct ReminderItem: Sendable, Equatable {
    public let id: String
    public let title: String
    public let notes: String?
    public let isCompleted: Bool
    public let completionDate: Date?
    public let priority: ReminderPriority
    public let dueDate: Date?
    public let dueDateIsAllDay: Bool
    public let alarmDate: Date?
    public let listID: String
    public let listName: String

    public init(
        id: String,
        title: String,
        notes: String? = nil,
        isCompleted: Bool = false,
        completionDate: Date? = nil,
        priority: ReminderPriority = .none,
        dueDate: Date? = nil,
        dueDateIsAllDay: Bool = false,
        alarmDate: Date? = nil,
        listID: String,
        listName: String
    ) {
        self.id = id
        self.title = title
        self.notes = notes
        self.isCompleted = isCompleted
        self.completionDate = completionDate
        self.priority = priority
        self.dueDate = dueDate
        self.dueDateIsAllDay = dueDateIsAllDay
        self.alarmDate = alarmDate
        self.listID = listID
        self.listName = listName
    }
}

/// A date the user gave, and whether it named a day without a time.
public struct ParsedUserDate: Equatable, Sendable {
    public let date: Date
    public let isDateOnly: Bool

    public init(date: Date, isDateOnly: Bool) {
        self.date = date
        self.isDateOnly = isDateOnly
    }
}

/// A due date as EventKit stores it: Gregorian components in the user's time zone. EventKit
/// needs a Gregorian due calendar and a matching start date.
public struct ReminderDue: Sendable, Equatable {
    public let components: DateComponents
    public let date: Date
    public let isDateOnly: Bool
}

public struct ReminderDraft: Sendable, Equatable {
    public let title: String
    public let notes: String?
    public let due: ReminderDue?
    public let alarmDate: Date?
    public let priority: ReminderPriority
}

/// What an edit changes; `nil` leaves a field as it is, and `.some(nil)` clears it.
public struct ReminderUpdate: Sendable, Equatable {
    public var title: String?
    public var notes: String?
    public var due: ReminderDue??
    public var alarmDate: Date??
    public var priority: ReminderPriority?
    public var listID: String?
    public var isCompleted: Bool?

    public init(
        title: String? = nil,
        notes: String? = nil,
        due: ReminderDue?? = nil,
        alarmDate: Date?? = nil,
        priority: ReminderPriority? = nil,
        listID: String? = nil,
        isCompleted: Bool? = nil
    ) {
        self.title = title
        self.notes = notes
        self.due = due
        self.alarmDate = alarmDate
        self.priority = priority
        self.listID = listID
        self.isCompleted = isCompleted
    }
}

public struct ReminderListSummary: Sendable, Equatable {
    public let list: ReminderList
    public let openCount: Int
    public let overdueCount: Int
}

public enum RemindersAuthorizationStatus: String, Sendable, Equatable {
    case notDetermined = "not-determined"
    case restricted
    case denied
    case writeOnly = "write-only"
    case fullAccess = "full-access"

    public var isAuthorized: Bool {
        self == .fullAccess
    }
}

public enum RemindersError: Error, Sendable, Equatable {
    case accessDenied
    case writeOnlyAccess
    case invalid(String)
    case invalidDate(String)
    case listNotFound(String)
    case ambiguousList(String, matches: [ReminderList])
    case noDefaultList
    case reminderNotFound(String)
    case ambiguousIdentifier(String, matches: [String])
    case invalidIdentifier(String)
    case operationFailed(String)

    public var message: String {
        switch self {
        case .accessDenied:
            "JT has no access to Reminders. The user can allow JT in System Settings > Privacy & Security > Reminders."
        case .writeOnlyAccess:
            "JT's Reminders access is add-only. The user can switch JT to Full Access in System Settings > Privacy & Security > Reminders."
        case .invalid(let message):
            message
        case .invalidDate(let input):
            "Invalid date: \"\(input)\". Give an ISO 8601 date and time, a day as YYYY-MM-DD, or today or tomorrow."
        case .listNotFound(let name):
            "List not found: \"\(name)\"."
        case .ambiguousList(let name, _):
            "\"\(name)\" matches more than one list; give its list_id."
        case .noDefaultList:
            "The user has no default Reminders list; name one."
        case .reminderNotFound(let id):
            "Reminder not found: \"\(id)\"."
        case .ambiguousIdentifier(let input, let matches):
            "Identifier \"\(input)\" matches more than one reminder: \(matches.joined(separator: ", "))."
        case .invalidIdentifier(let input):
            "Invalid identifier: \"\(input)\". Give the reminder's id, or at least its first \(ReminderIDResolver.minimumPrefixLength) characters."
        case .operationFailed(let message):
            message
        }
    }
}

// MARK: - The EventKit seam

/// The user's Reminders store. Only reminders are ever asked for, never calendars.
public protocol RemindersStoring: Sendable {
    func authorizationStatus() async -> RemindersAuthorizationStatus
    /// Asks macOS for full access to Reminders, which prompts the user once.
    func requestFullAccess() async throws -> Bool
    func lists() async -> [ReminderList]
    func defaultList() async -> ReminderList?
    /// The reminders in the given lists, or in every list when `nil`.
    func reminders(inListIDs listIDs: [String]?) async throws -> [ReminderItem]
    func createReminder(_ draft: ReminderDraft, listID: String) async throws -> ReminderItem
    func updateReminder(id: String, update: ReminderUpdate) async throws -> ReminderItem
    func deleteReminder(id: String) async throws
    func createList(name: String) async throws -> ReminderList
    func renameList(id: String, newName: String) async throws
    func deleteList(id: String) async throws
}

// MARK: - Resolving lists and reminders

public enum ReminderListResolver {
    public static func normalizedName(_ value: String) -> String {
        value
            .folding(options: [.caseInsensitive, .diacriticInsensitive], locale: .current)
            .unicodeScalars
            .filter { scalar in
                switch scalar.properties.generalCategory {
                case .uppercaseLetter, .lowercaseLetter, .titlecaseLetter, .modifierLetter,
                     .otherLetter, .decimalNumber:
                    return true
                default:
                    return false
                }
            }
            .map(String.init)
            .joined()
            .lowercased()
    }

    /// One list by name: exact, then ignoring case, then ignoring case, accents, spaces and
    /// symbols; more than one match at a step is ambiguous.
    public static func resolve(_ name: String, in lists: [ReminderList]) throws -> ReminderList {
        let exactMatches = lists.filter { $0.title == name }
        if exactMatches.count == 1, let match = exactMatches.first {
            return match
        }
        if exactMatches.count > 1 {
            throw RemindersError.ambiguousList(name, matches: exactMatches)
        }

        let caseMatches = lists.filter {
            $0.title.compare(name, options: [.caseInsensitive]) == .orderedSame
        }
        if caseMatches.count == 1, let match = caseMatches.first {
            return match
        }
        if caseMatches.count > 1 {
            throw RemindersError.ambiguousList(name, matches: caseMatches)
        }

        let normalized = normalizedName(name)
        guard !normalized.isEmpty else {
            throw RemindersError.listNotFound(name)
        }
        let normalizedMatches = lists.filter {
            let title = normalizedName($0.title)
            return !title.isEmpty && title == normalized
        }
        if normalizedMatches.count == 1, let match = normalizedMatches.first {
            return match
        }
        if normalizedMatches.count > 1 {
            throw RemindersError.ambiguousList(name, matches: normalizedMatches)
        }

        throw RemindersError.listNotFound(name)
    }

    /// Lists to read from: every list with exactly that name, or the one `resolve` finds.
    public static func resolveForRead(_ name: String, in lists: [ReminderList]) throws -> [ReminderList] {
        let exactMatches = lists.filter { $0.title == name }
        if !exactMatches.isEmpty {
            return exactMatches
        }
        return [try resolve(name, in: lists)]
    }

    /// One list by its id or the start of it.
    public static func resolveID(_ id: String, in lists: [ReminderList]) throws -> ReminderList {
        let matches = lists.filter { $0.id.lowercased().hasPrefix(id.lowercased()) }
        if matches.count == 1, let match = matches.first {
            return match
        }
        if matches.count > 1 {
            throw RemindersError.ambiguousList(id, matches: matches)
        }
        throw RemindersError.listNotFound(id)
    }
}

public enum ReminderIDResolver {
    public static let minimumPrefixLength = 4

    /// Reminders by their ids or the start of them, each once.
    public static func resolve(_ inputs: [String], from reminders: [ReminderItem]) throws -> [ReminderItem] {
        let sorted = ReminderFiltering.sort(reminders)
        var resolved: [ReminderItem] = []
        var seen: Set<String> = []
        for input in inputs {
            let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.count < minimumPrefixLength {
                throw RemindersError.invalidIdentifier(trimmed)
            }
            let matches = sorted.filter { $0.id.lowercased().hasPrefix(trimmed.lowercased()) }
            if matches.isEmpty {
                throw RemindersError.reminderNotFound(trimmed)
            }
            if matches.count > 1 {
                throw RemindersError.ambiguousIdentifier(trimmed, matches: matches.map(\.id))
            }
            if let match = matches.first, seen.insert(match.id).inserted {
                resolved.append(match)
            }
        }
        return resolved
    }
}

// MARK: - Filtering and dates

public enum ReminderFilter: String, Codable, CaseIterable, Sendable {
    case today
    case tomorrow
    case week
    case overdue
    case upcoming
    case open
    case completed
    case all
}

public enum ReminderFiltering {
    public static func apply(
        _ reminders: [ReminderItem],
        filter: ReminderFilter,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> [ReminderItem] {
        let startOfToday = calendar.startOfDay(for: now)
        let startOfTomorrow = calendar.date(byAdding: .day, value: 1, to: startOfToday) ?? startOfToday
        let startOfDayAfterTomorrow =
            calendar.date(byAdding: .day, value: 2, to: startOfToday) ?? startOfTomorrow
        switch filter {
        case .today:
            return reminders.filter { reminder in
                let isToday = reminder.dueDate.map { $0 >= startOfToday && $0 < startOfTomorrow } ?? false
                let isOverdue = reminder.dueDate.map { $0 < startOfToday } ?? false
                return !reminder.isCompleted && (isToday || isOverdue)
            }
        case .tomorrow:
            return reminders.filter { reminder in
                let isTomorrow = reminder.dueDate.map {
                    $0 >= startOfTomorrow && $0 < startOfDayAfterTomorrow
                } ?? false
                return !reminder.isCompleted && isTomorrow
            }
        case .week:
            let interval = calendar.dateInterval(of: .weekOfYear, for: now)
            let start = interval?.start ?? startOfToday
            let end = interval?.end ?? now
            return reminders.filter { reminder in
                let inWeek = reminder.dueDate.map { $0 >= start && $0 < end } ?? false
                return !reminder.isCompleted && inWeek
            }
        case .overdue:
            return reminders.filter { reminder in
                let isOverdue = reminder.dueDate.map { $0 < startOfToday } ?? false
                return !reminder.isCompleted && isOverdue
            }
        case .upcoming:
            return reminders.filter { !$0.isCompleted && $0.dueDate != nil }
        case .open:
            return reminders.filter { !$0.isCompleted }
        case .completed:
            return reminders.filter(\.isCompleted)
        case .all:
            return reminders
        }
    }

    /// Soonest due first, undated last, then by title, then by id, so the order is stable.
    public static func sort(_ reminders: [ReminderItem]) -> [ReminderItem] {
        reminders.sorted { lhs, rhs in
            switch (lhs.dueDate, rhs.dueDate) {
            case (nil, nil):
                break
            case (nil, _?):
                return false
            case (_?, nil):
                return true
            case (let left?, let right?):
                if left != right {
                    return left < right
                }
            }
            if lhs.title != rhs.title {
                return lhs.title < rhs.title
            }
            return lhs.id < rhs.id
        }
    }
}

public enum ReminderDateParsing {
    /// Reads a date in the calendar's time zone; an explicit ISO offset takes precedence.
    public static func parse(
        _ input: String,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> ParsedUserDate? {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        if let relative = parseRelativeDate(trimmed.lowercased(), now: now, calendar: calendar) {
            return relative
        }

        let absolute = trimmed.uppercased()
        for (pattern, format, isDateOnly) in absoluteFormats {
            // The field order is chosen before parsing, so a day-first date is never reread.
            guard absolute.range(of: "\\A\(pattern)\\z", options: .regularExpression) != nil else {
                continue
            }
            let formatter = DateFormatter()
            formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.calendar = Calendar(identifier: .gregorian)
            formatter.timeZone = calendar.timeZone
            formatter.dateFormat = format
            formatter.isLenient = false
            return formatter.date(from: absolute).map { ParsedUserDate(date: $0, isDateOnly: isDateOnly) }
        }
        return nil
    }

    private static func parseRelativeDate(_ input: String, now: Date, calendar: Calendar) -> ParsedUserDate? {
        switch input {
        case "today":
            return ParsedUserDate(date: calendar.startOfDay(for: now), isDateOnly: true)
        case "tomorrow":
            return calendar.date(byAdding: .day, value: 1, to: calendar.startOfDay(for: now))
                .map { ParsedUserDate(date: $0, isDateOnly: true) }
        case "yesterday":
            return calendar.date(byAdding: .day, value: -1, to: calendar.startOfDay(for: now))
                .map { ParsedUserDate(date: $0, isDateOnly: true) }
        case "now":
            return ParsedUserDate(date: now, isDateOnly: false)
        default:
            return nil
        }
    }

    private static var absoluteFormats: [(pattern: String, format: String, isDateOnly: Bool)] {
        let date = "[0-9]{4}[-/.][0-9]{1,2}[-/.][0-9]{1,2}"
        let time = "(?:[01]?[0-9]|2[0-3]):[0-5]?[0-9]"
        let seconds = "\(time):[0-5]?[0-9]"
        let zone = "(?:Z|[+-](?:[01][0-9]|2[0-3]):?[0-5][0-9])"
        return [
            ("\(date)T\(seconds)\\.[0-9]+\(zone)", "yyyy-MM-dd'T'HH:mm:ss.SSSSSSXXXXX", false),
            ("\(date)T\(seconds)\(zone)", "yyyy-MM-dd'T'HH:mm:ssXXXXX", false),
            ("\(date)T\(seconds)\\.[0-9]+", "yyyy-MM-dd'T'HH:mm:ss.SSSSSS", false),
            ("\(date)T\(seconds)", "yyyy-MM-dd'T'HH:mm:ss", false),
            ("\(date)T\(time)", "yyyy-MM-dd'T'HH:mm", false),
            (date, "yyyy-MM-dd", true),
            ("\(date) +\(time)", "yyyy-MM-dd HH:mm", false),
            ("\(date) +\(seconds)", "yyyy-MM-dd HH:mm:ss", false),
            ("[0-9]{1,2}/[0-9]{1,2}/[0-9]{4}", "MM/dd/yyyy", true),
            ("[0-9]{1,2}/[0-9]{1,2}/[0-9]{4} +\(time)", "MM/dd/yyyy HH:mm", false),
            ("[0-9]{1,2}-[0-9]{1,2}-[0-9]{2}", "dd-MM-yy", true),
            ("[0-9]{1,2}-[0-9]{1,2}-[0-9]{4}", "dd-MM-yyyy", true),
        ]
    }

    /// The due date as Gregorian components in the time zone: the day alone for a date, or the
    /// day and time to the second.
    public static func due(_ parsed: ParsedUserDate, timeZone: TimeZone) -> ReminderDue {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        let fields: Set<Calendar.Component> = parsed.isDateOnly
            ? [.year, .month, .day]
            : [.year, .month, .day, .hour, .minute, .second]
        var components = calendar.dateComponents(fields, from: parsed.date)
        components.calendar = calendar
        components.timeZone = timeZone
        return ReminderDue(components: components, date: parsed.date, isDateOnly: parsed.isDateOnly)
    }

    /// The date stored components name, in their own calendar when they carry one.
    public static func date(fromDueComponents components: DateComponents?, calendar: Calendar = .current) -> Date? {
        guard let components else { return nil }
        if components.calendar != nil {
            return components.date
        }
        return calendar.date(from: components)
    }

    public static func isAllDay(_ components: DateComponents?) -> Bool {
        guard let components else { return false }
        return components.hour == nil && components.minute == nil && components.second == nil
    }
}

// MARK: - The service

/// The user's own Reminders: list, add, edit, complete and delete reminders, and list, create,
/// rename and delete lists. Every call checks JT's Reminders access first, and asks macOS for it
/// while the user hasn't decided.
public struct RemindersService: Sendable {
    public static let defaultLimit = 50
    public static let maximumLimit = 500

    private let store: any RemindersStoring
    private let calendar: Calendar
    private let now: @Sendable () -> Date

    public init(
        store: any RemindersStoring = EventKitRemindersStore(),
        calendar: Calendar = .current,
        now: @escaping @Sendable () -> Date = { Date() }
    ) {
        self.store = store
        self.calendar = calendar
        self.now = now
    }

    func requireAccess() async throws {
        switch await store.authorizationStatus() {
        case .notDetermined:
            guard try await store.requestFullAccess() else {
                throw RemindersError.accessDenied
            }
        case .denied, .restricted:
            throw RemindersError.accessDenied
        case .writeOnly:
            throw RemindersError.writeOnlyAccess
        case .fullAccess:
            break
        }
    }

    public func list(
        filter: ReminderFilter?,
        limit: Int?,
        listID: String?,
        listName: String?
    ) async throws -> [ReminderItem] {
        try await requireAccess()
        let listIDs = try await readListIDs(listID: listID, listName: listName)
        let reminders = try await store.reminders(inListIDs: listIDs)
        let filtered = ReminderFiltering.apply(
            reminders,
            filter: filter ?? .open,
            now: now(),
            calendar: calendar
        )
        let limit = max(1, min(limit ?? Self.defaultLimit, Self.maximumLimit))
        return Array(ReminderFiltering.sort(filtered).prefix(limit))
    }

    public func add(
        title rawTitle: String?,
        notes rawNotes: String?,
        due rawDue: String?,
        alarm rawAlarm: String?,
        priority: ReminderPriority?,
        listID: String?,
        listName: String?
    ) async throws -> ReminderItem {
        try await requireAccess()
        let title = rawTitle?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !title.isEmpty else {
            throw RemindersError.invalid("A reminder needs a title.")
        }
        let notes = rawNotes?.trimmingCharacters(in: .whitespacesAndNewlines)
        let due = try nonEmpty(rawDue).map { ReminderDateParsing.due(try parse($0), timeZone: calendar.timeZone) }
        let alarm = try nonEmpty(rawAlarm).map { try parse($0).date }
        let list = try await addList(listID: listID, listName: listName)
        let draft = ReminderDraft(
            title: title,
            notes: notes?.isEmpty == false ? notes : nil,
            due: due,
            alarmDate: alarm ?? due.flatMap { $0.isDateOnly ? nil : $0.date },
            priority: priority ?? .none
        )
        return try await store.createReminder(draft, listID: list.id)
    }

    public struct Edit: Sendable, Equatable {
        public var title: String?
        public var notes: String?
        public var due: String?
        public var clearDue = false
        public var alarm: String?
        public var clearAlarm = false
        public var priority: ReminderPriority?
        public var listID: String?
        public var listName: String?
        public var completed: Bool?

        public init(
            title: String? = nil,
            notes: String? = nil,
            due: String? = nil,
            clearDue: Bool = false,
            alarm: String? = nil,
            clearAlarm: Bool = false,
            priority: ReminderPriority? = nil,
            listID: String? = nil,
            listName: String? = nil,
            completed: Bool? = nil
        ) {
            self.title = title
            self.notes = notes
            self.due = due
            self.clearDue = clearDue
            self.alarm = alarm
            self.clearAlarm = clearAlarm
            self.priority = priority
            self.listID = listID
            self.listName = listName
            self.completed = completed
        }
    }

    /// Changes one reminder. A new due date leaves its alarms as they are; the alarm changes
    /// only when asked.
    public func edit(id: String?, _ edit: Edit) async throws -> ReminderItem {
        try await requireAccess()
        guard let id = nonEmpty(id) else {
            throw RemindersError.invalid("Give the id of the reminder to change.")
        }
        var update = try updates(for: edit)
        if nonEmpty(edit.listID) != nil || nonEmpty(edit.listName) != nil {
            update.listID = try await targetList(listID: edit.listID, listName: edit.listName).id
        }
        guard update != ReminderUpdate() else {
            throw RemindersError.invalid("No changes were given.")
        }
        let reminder = try await resolve([id]).first
        guard let reminder else {
            throw RemindersError.reminderNotFound(id)
        }
        return try await store.updateReminder(id: reminder.id, update: update)
    }

    public func complete(ids: [String]?) async throws -> [ReminderItem] {
        try await requireAccess()
        var completed: [ReminderItem] = []
        for reminder in try await resolve(requiredIDs(ids)) {
            completed.append(try await store.updateReminder(
                id: reminder.id,
                update: ReminderUpdate(isCompleted: true)
            ))
        }
        return completed
    }

    public func delete(ids: [String]?) async throws -> Int {
        try await requireAccess()
        var deleted = 0
        for reminder in try await resolve(requiredIDs(ids)) {
            try await store.deleteReminder(id: reminder.id)
            deleted += 1
        }
        return deleted
    }

    /// Every list, with how many reminders are open in it and how many of those are overdue.
    public func lists() async throws -> [ReminderListSummary] {
        try await requireAccess()
        let lists = await store.lists()
        let reminders = try await store.reminders(inListIDs: nil)
        let startOfToday = calendar.startOfDay(for: now())
        var counts: [String: (open: Int, overdue: Int)] = [:]
        for reminder in reminders where !reminder.isCompleted {
            let entry = counts[reminder.listID] ?? (0, 0)
            let overdue = (reminder.dueDate.map { $0 < startOfToday } ?? false) ? 1 : 0
            counts[reminder.listID] = (entry.open + 1, entry.overdue + overdue)
        }
        return lists.map { list in
            let entry = counts[list.id] ?? (0, 0)
            return ReminderListSummary(list: list, openCount: entry.open, overdueCount: entry.overdue)
        }
    }

    /// Creates a list unless one by that name exists; says which.
    public func createList(name rawName: String?) async throws -> (list: ReminderList, created: Bool) {
        try await requireAccess()
        guard let name = nonEmpty(rawName)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !name.isEmpty
        else {
            throw RemindersError.invalid("Give the new list's name.")
        }
        do {
            return (try ReminderListResolver.resolve(name, in: await store.lists()), false)
        } catch RemindersError.listNotFound {
            return (try await store.createList(name: name), true)
        }
    }

    public func renameList(
        listID: String?,
        listName: String?,
        newName rawNewName: String?
    ) async throws -> ReminderList {
        try await requireAccess()
        guard let newName = nonEmpty(rawNewName)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !newName.isEmpty
        else {
            throw RemindersError.invalid("Give the list's new name.")
        }
        let list = try await targetList(listID: listID, listName: listName)
        try await store.renameList(id: list.id, newName: newName)
        return ReminderList(id: list.id, title: newName)
    }

    public func deleteList(listID: String?, listName: String?) async throws -> ReminderList {
        try await requireAccess()
        let list = try await targetList(listID: listID, listName: listName)
        try await store.deleteList(id: list.id)
        return list
    }

    // MARK: Lists

    /// The list a new reminder goes to: by id, then by name, then the user's default list.
    private func addList(listID: String?, listName: String?) async throws -> ReminderList {
        let lists = await store.lists()
        if let id = nonEmpty(listID), let list = try? ReminderListResolver.resolveID(id, in: lists) {
            return list
        }
        if let name = nonEmpty(listName) {
            return try ReminderListResolver.resolve(name, in: lists)
        }
        guard let list = await store.defaultList() else {
            throw RemindersError.noDefaultList
        }
        return list
    }

    /// The one list an action names: by id, then by name.
    private func targetList(listID: String?, listName: String?) async throws -> ReminderList {
        let lists = await store.lists()
        let id = nonEmpty(listID)
        if let id, let list = try? ReminderListResolver.resolveID(id, in: lists) {
            return list
        }
        if let name = nonEmpty(listName) {
            return try ReminderListResolver.resolve(name, in: lists)
        }
        if let id {
            return try ReminderListResolver.resolveID(id, in: lists)
        }
        throw RemindersError.invalid("Give the list's name or list_id.")
    }

    /// The lists to read from, or every list when none is named.
    private func readListIDs(listID: String?, listName: String?) async throws -> [String]? {
        if nonEmpty(listID) == nil, let name = nonEmpty(listName) {
            return try ReminderListResolver.resolveForRead(name, in: await store.lists()).map(\.id)
        }
        guard nonEmpty(listID) != nil else { return nil }
        return [try await targetList(listID: listID, listName: listName).id]
    }

    // MARK: Reminders

    private func resolve(_ ids: [String]) async throws -> [ReminderItem] {
        try ReminderIDResolver.resolve(ids, from: await store.reminders(inListIDs: nil))
    }

    private func requiredIDs(_ ids: [String]?) throws -> [String] {
        let ids = (ids ?? []).filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        guard !ids.isEmpty else {
            throw RemindersError.invalid("Give the ids of the reminders.")
        }
        return ids
    }

    private func updates(for edit: Edit) throws -> ReminderUpdate {
        if nonEmpty(edit.due) != nil && edit.clearDue {
            throw RemindersError.invalid("Use either due or clear_due, not both.")
        }
        if nonEmpty(edit.alarm) != nil && edit.clearAlarm {
            throw RemindersError.invalid("Use either alarm or clear_alarm, not both.")
        }
        var update = ReminderUpdate(priority: edit.priority, isCompleted: edit.completed)
        if let title = edit.title {
            let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw RemindersError.invalid("A reminder needs a title.")
            }
            update.title = trimmed
        }
        update.notes = edit.notes
        if let due = nonEmpty(edit.due) {
            update.due = .some(ReminderDateParsing.due(try parse(due), timeZone: calendar.timeZone))
        } else if edit.clearDue {
            update.due = .some(nil)
        }
        if let alarm = nonEmpty(edit.alarm) {
            update.alarmDate = .some(try parse(alarm).date)
        } else if edit.clearAlarm {
            update.alarmDate = .some(nil)
        }
        return update
    }

    private func parse(_ value: String) throws -> ParsedUserDate {
        guard let parsed = ReminderDateParsing.parse(value, now: now(), calendar: calendar) else {
            throw RemindersError.invalidDate(value)
        }
        return parsed
    }

    private func nonEmpty(_ value: String?) -> String? {
        guard let value, !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return nil
        }
        return value
    }
}

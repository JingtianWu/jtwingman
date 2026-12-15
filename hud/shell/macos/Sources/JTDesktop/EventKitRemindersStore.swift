import EventKit
import Foundation

extension RemindersAuthorizationStatus {
    public init(eventKitStatus: EKAuthorizationStatus) {
        switch eventKitStatus {
        case .notDetermined: self = .notDetermined
        case .restricted: self = .restricted
        case .denied: self = .denied
        case .writeOnly: self = .writeOnly
        case .fullAccess, .authorized: self = .fullAccess
        @unknown default: self = .denied
        }
    }
}

/// A list move EventKit refuses (shared lists) gets a message that says so; every other save
/// failure is kept as it was.
enum ReminderUpdateSave {
    static let moveRejectedMessage =
        "EventKit refused to move the reminder to another list; moves involving shared lists may not be supported. The user can move it in Reminders, and the other changes can then be made again."

    static func save(isMoving: Bool, using save: () throws -> Void) throws {
        do {
            try save()
        } catch {
            let failure = error as NSError
            guard isMoving, failure.domain == "com.apple.reminderkit", failure.code == -3002 else {
                throw error
            }
            throw RemindersError.operationFailed(moveRejectedMessage)
        }
    }
}

/// The user's Reminders through EventKit. The event store is made only when a call needs it, and
/// only reminders are ever asked for.
public actor EventKitRemindersStore: RemindersStoring {
    static let fetchTimeout: TimeInterval = 30

    private var store: EKEventStore?
    private let calendar: Calendar

    public init(calendar: Calendar = .current) {
        self.calendar = calendar
    }

    private var eventStore: EKEventStore {
        if let store {
            return store
        }
        let created = EKEventStore()
        store = created
        return created
    }

    public func authorizationStatus() -> RemindersAuthorizationStatus {
        RemindersAuthorizationStatus(eventKitStatus: EKEventStore.authorizationStatus(for: .reminder))
    }

    public func requestFullAccess() async throws -> Bool {
        let store = eventStore
        return try await withCheckedThrowingContinuation { continuation in
            store.requestFullAccessToReminders { granted, error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume(returning: granted)
                }
            }
        }
    }

    public func lists() -> [ReminderList] {
        eventStore.calendars(for: .reminder).map(Self.list(from:))
    }

    public func defaultList() -> ReminderList? {
        eventStore.defaultCalendarForNewReminders().map(Self.list(from:))
    }

    public func reminders(inListIDs listIDs: [String]?) async throws -> [ReminderItem] {
        let store = eventStore
        let calendars: [EKCalendar]? = listIDs.map { ids in
            store.calendars(for: .reminder).filter { ids.contains($0.calendarIdentifier) }
        }
        if let calendars, calendars.isEmpty {
            return []
        }
        let calendar = calendar
        let once = FetchOnce()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                once.install(continuation)
                let predicate = store.predicateForReminders(in: calendars)
                let request = store.fetchReminders(matching: predicate) { reminders in
                    once.finish(.success((reminders ?? []).compactMap {
                        Self.item(from: $0, calendar: calendar)
                    }))
                }
                once.onCancel { store.cancelFetchRequest(request) }
                DispatchQueue.global().asyncAfter(deadline: .now() + Self.fetchTimeout) {
                    once.cancelWith(RemindersError.operationFailed(
                        "Reminders did not answer within 30 seconds."
                    ))
                }
            }
        } onCancel: {
            once.cancelWith(CancellationError())
        }
    }

    public func createReminder(_ draft: ReminderDraft, listID: String) throws -> ReminderItem {
        let store = eventStore
        let reminder = EKReminder(eventStore: store)
        reminder.title = draft.title
        reminder.notes = draft.notes
        reminder.calendar = try calendar(withID: listID)
        reminder.priority = draft.priority.eventKitValue
        if let due = draft.due {
            reminder.startDateComponents = due.components
            reminder.dueDateComponents = due.components
        }
        if let alarmDate = draft.alarmDate {
            reminder.addAlarm(EKAlarm(absoluteDate: alarmDate))
        }
        try store.save(reminder, commit: true)
        return try item(from: reminder)
    }

    public func updateReminder(id: String, update: ReminderUpdate) throws -> ReminderItem {
        let reminder = try reminder(withID: id)
        let originalListID = reminder.calendar?.calendarIdentifier

        if let title = update.title {
            reminder.title = title
        }
        if let notes = update.notes {
            reminder.notes = notes
        }
        if let dueUpdate = update.due {
            reminder.dueDateComponents = nil
            reminder.startDateComponents = dueUpdate?.components
            reminder.dueDateComponents = dueUpdate?.components
        }
        if let alarmUpdate = update.alarmDate {
            Self.replaceDateAlarms(on: reminder, with: alarmUpdate)
        }
        if let priority = update.priority {
            reminder.priority = priority.eventKitValue
        }
        if let listID = update.listID {
            reminder.calendar = try calendar(withID: listID)
        }
        if let isCompleted = update.isCompleted {
            reminder.isCompleted = isCompleted
        }

        let store = eventStore
        try ReminderUpdateSave.save(
            isMoving: reminder.calendar?.calendarIdentifier != originalListID
        ) {
            try store.save(reminder, commit: true)
        }
        return try item(from: reminder)
    }

    public func deleteReminder(id: String) throws {
        try eventStore.remove(reminder(withID: id), commit: true)
    }

    public func createList(name: String) throws -> ReminderList {
        let store = eventStore
        let list = EKCalendar(for: .reminder, eventStore: store)
        list.title = name
        guard let source = store.defaultCalendarForNewReminders()?.source else {
            throw RemindersError.operationFailed("Reminders has no account to make the list in.")
        }
        list.source = source
        try store.saveCalendar(list, commit: true)
        return Self.list(from: list)
    }

    public func renameList(id: String, newName: String) throws {
        let list = try calendar(withID: id)
        guard list.allowsContentModifications else {
            throw RemindersError.operationFailed("That list can't be changed.")
        }
        list.title = newName
        try eventStore.saveCalendar(list, commit: true)
    }

    public func deleteList(id: String) throws {
        let list = try calendar(withID: id)
        guard list.allowsContentModifications else {
            throw RemindersError.operationFailed("That list can't be deleted.")
        }
        try eventStore.removeCalendar(list, commit: true)
    }

    // MARK: Helpers

    private func reminder(withID id: String) throws -> EKReminder {
        guard let reminder = eventStore.calendarItem(withIdentifier: id) as? EKReminder else {
            throw RemindersError.reminderNotFound(id)
        }
        return reminder
    }

    private func calendar(withID id: String) throws -> EKCalendar {
        guard let list = eventStore.calendars(for: .reminder).first(where: { $0.calendarIdentifier == id }) else {
            throw RemindersError.listNotFound(id)
        }
        return list
    }

    private func item(from reminder: EKReminder) throws -> ReminderItem {
        guard let item = Self.item(from: reminder, calendar: calendar) else {
            throw RemindersError.operationFailed("The reminder has no list.")
        }
        return item
    }

    private static func list(from calendar: EKCalendar) -> ReminderList {
        ReminderList(id: calendar.calendarIdentifier, title: calendar.title)
    }

    /// The reminder as JT reports it; a reminder without a list is skipped.
    private static func item(from reminder: EKReminder, calendar: Calendar) -> ReminderItem? {
        guard let list = reminder.calendar else { return nil }
        let components = reminder.dueDateComponents
        return ReminderItem(
            id: reminder.calendarItemIdentifier,
            title: reminder.title ?? "",
            notes: reminder.notes,
            isCompleted: reminder.isCompleted,
            completionDate: reminder.completionDate,
            priority: ReminderPriority(eventKitValue: Int(reminder.priority)),
            dueDate: ReminderDateParsing.date(fromDueComponents: components, calendar: calendar),
            dueDateIsAllDay: ReminderDateParsing.isAllDay(components),
            alarmDate: reminder.alarms?.compactMap(\.absoluteDate).min(),
            listID: list.calendarIdentifier,
            listName: list.title
        )
    }

    /// Replaces the dated alarms, keeping location and relative ones.
    private static func replaceDateAlarms(on reminder: EKReminder, with date: Date?) {
        let dated = (reminder.alarms ?? []).filter {
            $0.structuredLocation == nil && $0.absoluteDate != nil
        }
        for alarm in dated {
            reminder.removeAlarm(alarm)
        }
        if let date {
            reminder.addAlarm(EKAlarm(absoluteDate: date))
        }
    }
}

/// Resumes a fetch's continuation once: with its result, a timeout or cancellation, which also
/// cancels the fetch.
private final class FetchOnce: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<[ReminderItem], any Error>?
    private var pending: Result<[ReminderItem], any Error>?
    private var cancel: (@Sendable () -> Void)?
    private var finished = false

    func install(_ continuation: CheckedContinuation<[ReminderItem], any Error>) {
        lock.lock()
        if let pending {
            lock.unlock()
            continuation.resume(with: pending)
            return
        }
        self.continuation = continuation
        lock.unlock()
    }

    func onCancel(_ cancel: @escaping @Sendable () -> Void) {
        lock.lock()
        let alreadyFinished = finished
        if !alreadyFinished {
            self.cancel = cancel
        }
        lock.unlock()
    }

    func finish(_ result: Result<[ReminderItem], any Error>) {
        lock.lock()
        guard !finished else {
            lock.unlock()
            return
        }
        finished = true
        cancel = nil
        let continuation = continuation
        self.continuation = nil
        if continuation == nil {
            pending = result
        }
        lock.unlock()
        continuation?.resume(with: result)
    }

    func cancelWith(_ error: any Error) {
        lock.lock()
        let cancel = finished ? nil : self.cancel
        lock.unlock()
        finish(.failure(error))
        cancel?()
    }
}

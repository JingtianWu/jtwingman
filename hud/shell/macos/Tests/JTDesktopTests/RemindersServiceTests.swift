import EventKit
import Foundation
import Testing
@testable import JTDesktop

/// A stand-in for the user's Reminders store: it records every call, so no test reaches
/// EventKit or raises a macOS prompt.
actor StandInRemindersStore: RemindersStoring {
    enum Call: Equatable {
        case authorizationStatus
        case requestFullAccess
        case lists
        case defaultList
        case reminders([String]?)
        case create(ReminderDraft, listID: String)
        case update(id: String, ReminderUpdate)
        case delete(id: String)
        case createList(String)
        case renameList(id: String, String)
        case deleteList(id: String)
    }

    private(set) var calls: [Call] = []
    private var status: RemindersAuthorizationStatus
    private let grants: Bool
    private var storedLists: [ReminderList]
    private let defaultListValue: ReminderList?
    private var items: [ReminderItem]

    init(
        status: RemindersAuthorizationStatus = .fullAccess,
        grants: Bool = true,
        lists: [ReminderList] = [
            ReminderList(id: "AAAA-1111", title: "Shopping"),
            ReminderList(id: "BBBB-2222", title: "Café"),
        ],
        defaultList: ReminderList? = ReminderList(id: "DDDD-0000", title: "Reminders"),
        reminders: [ReminderItem] = []
    ) {
        self.status = status
        self.grants = grants
        storedLists = lists
        defaultListValue = defaultList
        items = reminders
    }

    /// The calls past the access check.
    var storeCalls: [Call] {
        calls.filter { $0 != .authorizationStatus && $0 != .requestFullAccess }
    }

    func authorizationStatus() -> RemindersAuthorizationStatus {
        calls.append(.authorizationStatus)
        return status
    }

    func requestFullAccess() -> Bool {
        calls.append(.requestFullAccess)
        status = grants ? .fullAccess : .denied
        return grants
    }

    func lists() -> [ReminderList] {
        calls.append(.lists)
        return storedLists
    }

    func defaultList() -> ReminderList? {
        calls.append(.defaultList)
        return defaultListValue
    }

    func reminders(inListIDs listIDs: [String]?) -> [ReminderItem] {
        calls.append(.reminders(listIDs))
        guard let listIDs else { return items }
        return items.filter { listIDs.contains($0.listID) }
    }

    func createReminder(_ draft: ReminderDraft, listID: String) -> ReminderItem {
        calls.append(.create(draft, listID: listID))
        let list = (storedLists + [defaultListValue].compactMap { $0 }).first { $0.id == listID }
        return ReminderItem(
            id: "NEW-\(items.count)",
            title: draft.title,
            notes: draft.notes,
            priority: draft.priority,
            dueDate: draft.due?.date,
            dueDateIsAllDay: draft.due?.isDateOnly ?? false,
            alarmDate: draft.alarmDate,
            listID: listID,
            listName: list?.title ?? ""
        )
    }

    func updateReminder(id: String, update: ReminderUpdate) throws -> ReminderItem {
        calls.append(.update(id: id, update))
        guard let item = items.first(where: { $0.id == id }) else {
            throw RemindersError.reminderNotFound(id)
        }
        return ReminderItem(
            id: item.id,
            title: update.title ?? item.title,
            notes: update.notes ?? item.notes,
            isCompleted: update.isCompleted ?? item.isCompleted,
            priority: update.priority ?? item.priority,
            dueDate: item.dueDate,
            listID: update.listID ?? item.listID,
            listName: item.listName
        )
    }

    func deleteReminder(id: String) {
        calls.append(.delete(id: id))
    }

    func createList(name: String) -> ReminderList {
        calls.append(.createList(name))
        return ReminderList(id: "NEW-LIST", title: name)
    }

    func renameList(id: String, newName: String) {
        calls.append(.renameList(id: id, newName))
    }

    func deleteList(id: String) {
        calls.append(.deleteList(id: id))
    }
}

private func gmt(_ hours: Int) -> TimeZone {
    TimeZone(secondsFromGMT: hours * 60 * 60)!
}

private func calendar(in timeZone: TimeZone) -> Calendar {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = timeZone
    return calendar
}

private func service(
    _ store: StandInRemindersStore,
    timeZone: TimeZone = gmt(0),
    now: Date = Date(timeIntervalSince1970: 1_784_368_800) // 2026-07-18 10:00 UTC
) -> RemindersService {
    RemindersService(store: store, calendar: calendar(in: timeZone), now: { now })
}

private func drafts(_ store: StandInRemindersStore) async -> [(ReminderDraft, String)] {
    await store.calls.compactMap {
        if case .create(let draft, let listID) = $0 { (draft, listID) } else { nil }
    }
}

private func updates(_ store: StandInRemindersStore) async -> [(String, ReminderUpdate)] {
    await store.calls.compactMap {
        if case .update(let id, let update) = $0 { (id, update) } else { nil }
    }
}

private func message(_ body: () async throws -> Void) async -> String? {
    do {
        try await body()
        return nil
    } catch let error as RemindersError {
        return error.message
    } catch {
        return "\(error)"
    }
}

struct RemindersServiceTests {
    // MARK: Due dates

    @Test func dueDateUsesGregorianComponentsAndAnAbsoluteAlarm() async throws {
        let dueISO = "2026-07-18T10:15:30+09:00"
        let expectedDate = try #require(ISO8601DateFormatter().date(from: dueISO))
        let timeZone = gmt(9)
        let store = StandInRemindersStore()

        _ = try await service(store, timeZone: timeZone).add(
            title: "Call the bank", notes: nil, due: dueISO, alarm: nil,
            priority: nil, listID: nil, listName: nil
        )

        let (draft, _) = try #require(await drafts(store).first)
        let due = try #require(draft.due)
        let dueCalendar = try #require(due.components.calendar)
        #expect(dueCalendar.identifier == .gregorian)
        #expect(due.components.timeZone == timeZone)
        #expect(dueCalendar.date(from: due.components) == expectedDate)
        #expect(due.components.hour == 10 && due.components.second == 30)
        #expect(!due.isDateOnly)
        #expect(draft.alarmDate == expectedDate)
    }

    @Test func missingDueLeavesTheReminderUnscheduled() async throws {
        for due: String? in [nil, "", " \n "] {
            let store = StandInRemindersStore()
            _ = try await service(store).add(
                title: "Milk", notes: nil, due: due, alarm: nil,
                priority: nil, listID: nil, listName: nil
            )
            let (draft, _) = try #require(await drafts(store).first)
            #expect(draft.due == nil)
            #expect(draft.alarmDate == nil)
        }
    }

    @Test func dueSerializationHonorsTheComponentsCalendar() throws {
        let timeZone = gmt(0)
        let gregorian = calendar(in: timeZone)
        let components = DateComponents(
            calendar: gregorian, timeZone: timeZone,
            year: 2026, month: 7, day: 18, hour: 10, minute: 15, second: 30
        )
        let expectedDate = try #require(gregorian.date(from: components))

        var buddhist = Calendar(identifier: .buddhist)
        buddhist.timeZone = timeZone
        #expect(buddhist.date(from: components) != expectedDate)
        #expect(ReminderDateParsing.date(fromDueComponents: components, calendar: buddhist) == expectedDate)
    }

    @Test func aDueDayHasNoTimeAndNoAlarmUnlessOneIsGiven() async throws {
        let store = StandInRemindersStore()
        _ = try await service(store).add(
            title: "Rent", notes: nil, due: "tomorrow", alarm: nil,
            priority: nil, listID: nil, listName: nil
        )
        _ = try await service(store).add(
            title: "Rent", notes: nil, due: "2026-07-20", alarm: "2026-07-20T08:55:00Z",
            priority: .high, listID: nil, listName: nil
        )

        let all = await drafts(store)
        let tomorrow = try #require(all.first?.0.due)
        #expect(tomorrow.isDateOnly)
        #expect(tomorrow.components.day == 19 && tomorrow.components.hour == nil)
        #expect(all.first?.0.alarmDate == nil)
        #expect(all.last?.0.alarmDate == ISO8601DateFormatter().date(from: "2026-07-20T08:55:00Z"))
        #expect(all.last?.0.priority == .high)
    }

    @Test func aTitleIsRequiredAndAnUnreadableDateIsRefused() async {
        let store = StandInRemindersStore()
        let reminders = service(store)
        #expect(await message {
            _ = try await reminders.add(
                title: "  \n", notes: nil, due: nil, alarm: nil,
                priority: nil, listID: nil, listName: nil
            )
        } == "A reminder needs a title.")
        #expect(await message {
            _ = try await reminders.add(
                title: "Milk", notes: nil, due: "next blue moon", alarm: nil,
                priority: nil, listID: nil, listName: nil
            )
        }?.hasPrefix("Invalid date: \"next blue moon\"") == true)
        #expect(await drafts(store).isEmpty)
    }

    // MARK: Lists

    @Test func listResolutionByIDThenNameThenDefault() async throws {
        let store = StandInRemindersStore()
        let reminders = service(store)
        func add(listID: String?, listName: String?) async throws -> String {
            try await reminders.add(
                title: "Milk", notes: nil, due: nil, alarm: nil,
                priority: nil, listID: listID, listName: listName
            ).listID
        }

        #expect(try await add(listID: "BBBB-2222", listName: "Shopping") == "BBBB-2222")
        #expect(try await add(listID: "bbbb", listName: nil) == "BBBB-2222")
        #expect(try await add(listID: "ZZZZ", listName: "shopping") == "AAAA-1111")
        #expect(try await add(listID: nil, listName: "cafe") == "BBBB-2222")
        #expect(try await add(listID: nil, listName: nil) == "DDDD-0000")
        #expect(await message { _ = try await add(listID: nil, listName: "Work") }
            == "List not found: \"Work\".")

        let noDefault = StandInRemindersStore(defaultList: nil)
        #expect(await message {
            _ = try await service(noDefault).add(
                title: "Milk", notes: nil, due: nil, alarm: nil,
                priority: nil, listID: nil, listName: nil
            )
        } == "The user has no default Reminders list; name one.")
    }

    @Test func listResolverMatchesExactCaseInsensitiveNormalizedNamesAndIDPrefixes() throws {
        let lists = [
            ReminderList(id: "AAAA-1111", title: "Work"),
            ReminderList(id: "BBBB-2222", title: "🗓️ Weekly 513"),
        ]
        #expect(try ReminderListResolver.resolve("Work", in: lists).id == "AAAA-1111")
        #expect(try ReminderListResolver.resolve("work", in: lists).id == "AAAA-1111")
        #expect(try ReminderListResolver.resolve("Weekly 513", in: lists).id == "BBBB-2222")
        #expect(try ReminderListResolver.resolveID("BBBB", in: lists).title == "🗓️ Weekly 513")
    }

    @Test func listResolverRejectsAmbiguousNames() {
        let lists = [
            ReminderList(id: "AAAA-1111", title: "Weekly 513"),
            ReminderList(id: "BBBB-2222", title: "🗓️ Weekly 513"),
        ]
        #expect(throws: RemindersError.self) {
            _ = try ReminderListResolver.resolve("Weekly513", in: lists)
        }
    }

    @Test func listResolverRejectsDuplicateExactNamesForChangesButReadsBoth() throws {
        let lists = [
            ReminderList(id: "AAAA-1111", title: "Work"),
            ReminderList(id: "BBBB-2222", title: "Work"),
        ]
        #expect(throws: RemindersError.self) {
            _ = try ReminderListResolver.resolve("Work", in: lists)
        }
        #expect(try ReminderListResolver.resolveForRead("Work", in: lists).map(\.id) == ["AAAA-1111", "BBBB-2222"])
    }

    @Test func listResolverDoesNotFuzzyMatchEmptyNormalizedNames() throws {
        let lists = [ReminderList(id: "AAAA-1111", title: "🛒")]
        #expect(try ReminderListResolver.resolve("🛒", in: lists).id == "AAAA-1111")
        #expect(throws: RemindersError.self) {
            _ = try ReminderListResolver.resolve("!!!", in: lists)
        }
    }

    @Test func anAmbiguousListComesBackWithTheListsToChooseFrom() async throws {
        let twins = [
            ReminderList(id: "AAAA-1111", title: "Work"),
            ReminderList(id: "BBBB-2222", title: "Work"),
        ]
        let store = StandInRemindersStore(lists: twins)
        let result = await RemindersHandler(service: service(store)).handle(
            RemindersArguments(action: .add, listName: "Work", title: "Milk")
        )
        #expect(result.state == .failed)
        #expect(result.message == "\"Work\" matches more than one list; give its list_id.")
        #expect(result.lists?.map(\.id) == ["AAAA-1111", "BBBB-2222"])
        #expect(await drafts(store).isEmpty)
    }

    @Test func listActionsCreateRenameAndDeleteTheNamedList() async throws {
        let store = StandInRemindersStore()
        let reminders = service(store)

        let existing = try await reminders.createList(name: "shopping")
        #expect(existing.created == false && existing.list.id == "AAAA-1111")
        let created = try await reminders.createList(name: " Errands ")
        #expect(created.created && created.list.title == "Errands")
        let renamed = try await reminders.renameList(listID: nil, listName: "Café", newName: "Coffee")
        #expect(renamed == ReminderList(id: "BBBB-2222", title: "Coffee"))
        let deleted = try await reminders.deleteList(listID: "AAAA", listName: nil)
        #expect(deleted.id == "AAAA-1111")
        #expect(await message { _ = try await reminders.deleteList(listID: nil, listName: nil) }
            == "Give the list's name or list_id.")
        #expect(await message { _ = try await reminders.deleteList(listID: "ZZZZ", listName: nil) }
            == "List not found: \"ZZZZ\".")

        #expect(await store.storeCalls.filter {
            switch $0 {
            case .createList, .renameList, .deleteList: true
            default: false
            }
        } == [
            .createList("Errands"),
            .renameList(id: "BBBB-2222", "Coffee"),
            .deleteList(id: "AAAA-1111"),
        ])
    }

    @Test func listListsCountsOpenAndOverdueReminders() async throws {
        let now = Date(timeIntervalSince1970: 1_784_368_800)
        let store = StandInRemindersStore(reminders: [
            ReminderItem(id: "R1", title: "a", dueDate: now.addingTimeInterval(-3 * 86_400), listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "R2", title: "b", listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "R3", title: "c", isCompleted: true, listID: "AAAA-1111", listName: "Shopping"),
        ])
        let summaries = try await service(store, now: now).lists()
        #expect(summaries.map(\.openCount) == [2, 0])
        #expect(summaries.map(\.overdueCount) == [1, 0])
    }

    // MARK: Listing reminders

    @Test func listShowsOpenRemindersSoonestFirstWithinTheLimit() async throws {
        let now = Date(timeIntervalSince1970: 1_784_368_800)
        let items = [
            ReminderItem(id: "R1", title: "undated", listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "R2", title: "later", dueDate: now.addingTimeInterval(7_200), listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "R3", title: "done", isCompleted: true, listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "R4", title: "sooner", dueDate: now.addingTimeInterval(3_600), listID: "BBBB-2222", listName: "Café"),
        ]
        let store = StandInRemindersStore(reminders: items)
        let reminders = service(store, now: now)

        #expect(try await reminders.list(filter: nil, limit: nil, listID: nil, listName: nil).map(\.id)
            == ["R4", "R2", "R1"])
        #expect(try await reminders.list(filter: .completed, limit: nil, listID: nil, listName: nil).map(\.id)
            == ["R3"])
        #expect(try await reminders.list(filter: .all, limit: 0, listID: nil, listName: nil).map(\.id)
            == ["R4"])
        #expect(try await reminders.list(filter: .today, limit: 900, listID: nil, listName: "shopping").map(\.id)
            == ["R2"])
        #expect(await store.calls.contains(.reminders(["AAAA-1111"])))
    }

    // MARK: Editing, completing and deleting

    private func storeWithReminders() -> StandInRemindersStore {
        StandInRemindersStore(reminders: [
            ReminderItem(id: "4A83-0001", title: "Call mom", listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "4A84-0002", title: "Buy milk", listID: "AAAA-1111", listName: "Shopping"),
        ])
    }

    @Test func aDueOnlyEditLeavesTheAlarm() async throws {
        let store = storeWithReminders()
        _ = try await service(store).edit(id: "4A83", .init(due: "2026-07-10 09:00"))
        let (id, update) = try #require(await updates(store).first)
        #expect(id == "4A83-0001")
        #expect(update.due??.isDateOnly == false)
        #expect(update.alarmDate == nil)
    }

    @Test func clearingOnlyTheDueLeavesTheAlarm() async throws {
        let store = storeWithReminders()
        _ = try await service(store).edit(id: "4A83-0001", .init(clearDue: true))
        let (_, update) = try #require(await updates(store).first)
        #expect(update.due != nil && update.due! == nil)
        #expect(update.alarmDate == nil)
    }

    @Test func dueAndAlarmChangeTogetherOnlyWhenBothAreGiven() async throws {
        let store = storeWithReminders()
        let reminders = service(store)
        _ = try await reminders.edit(id: "4A83", .init(due: "2026-07-10", alarm: "2026-07-10 08:55"))
        _ = try await reminders.edit(id: "4A83", .init(due: "2026-07-10", clearAlarm: true))
        _ = try await reminders.edit(id: "4A83", .init(clearDue: true, clearAlarm: true))

        let all = await updates(store).map(\.1)
        #expect(all[0].due??.isDateOnly == true)
        #expect(all[0].alarmDate != nil && all[0].alarmDate! != nil)
        #expect(all[1].due??.isDateOnly == true)
        #expect(all[1].alarmDate != nil && all[1].alarmDate! == nil)
        #expect(all[2].due != nil && all[2].due! == nil)
        #expect(all[2].alarmDate != nil && all[2].alarmDate! == nil)
    }

    @Test func conflictingDueAndAlarmChangesAreRefused() async {
        let store = storeWithReminders()
        let reminders = service(store)
        #expect(await message {
            _ = try await reminders.edit(id: "4A83", .init(due: "2026-07-10", clearDue: true))
        } == "Use either due or clear_due, not both.")
        #expect(await message {
            _ = try await reminders.edit(id: "4A83", .init(alarm: "2026-07-10 08:55", clearAlarm: true))
        } == "Use either alarm or clear_alarm, not both.")
        #expect(await message { _ = try await reminders.edit(id: "4A83", .init()) }
            == "No changes were given.")
        #expect(await updates(store).isEmpty)
    }

    @Test func anEditMovesTitlesPrioritiesListsAndCompletion() async throws {
        let store = storeWithReminders()
        let edited = try await service(store).edit(
            id: "4A84",
            .init(title: " Buy oat milk ", priority: .low, listName: "café", completed: true)
        )
        let (_, update) = try #require(await updates(store).first)
        #expect(update == ReminderUpdate(title: "Buy oat milk", priority: .low, listID: "BBBB-2222", isCompleted: true))
        #expect(edited.isCompleted && edited.listID == "BBBB-2222")
    }

    @Test func completeMarksEachNamedReminderOnce() async throws {
        let store = storeWithReminders()
        let completed = try await service(store).complete(ids: ["4A83", "4a84-0002", "4A83-0001"])
        #expect(completed.map(\.id) == ["4A83-0001", "4A84-0002"])
        #expect(completed.allSatisfy { $0.isCompleted })
        #expect(await updates(store).map(\.1) == [
            ReminderUpdate(isCompleted: true),
            ReminderUpdate(isCompleted: true),
        ])
    }

    @Test func idsMustBeLongEnoughAndUnambiguous() async {
        let store = storeWithReminders()
        let reminders = service(store)
        #expect(await message { _ = try await reminders.complete(ids: ["4A8"]) }
            == "Invalid identifier: \"4A8\". Give the reminder's id, or at least its first 4 characters.")
        #expect(await message { _ = try await reminders.complete(ids: ["4A8 "]) }?.hasPrefix("Invalid identifier") == true)
        #expect(await message { _ = try await reminders.delete(ids: ["4A8", "x"]) } != nil)
        let ambiguous = StandInRemindersStore(reminders: [
            ReminderItem(id: "4A83-0001", title: "a", listID: "AAAA-1111", listName: "Shopping"),
            ReminderItem(id: "4A83-0002", title: "b", listID: "AAAA-1111", listName: "Shopping"),
        ])
        #expect(await message { _ = try await service(ambiguous).delete(ids: ["4A83"]) }
            == "Identifier \"4A83\" matches more than one reminder: 4A83-0001, 4A83-0002.")
        #expect(await message { _ = try await reminders.delete(ids: ["FFFF"]) }
            == "Reminder not found: \"FFFF\".")
        #expect(await message { _ = try await reminders.delete(ids: []) }
            == "Give the ids of the reminders.")
        #expect(await store.storeCalls.allSatisfy {
            if case .delete = $0 { false } else if case .update = $0 { false } else { true }
        })
    }

    @Test func deleteRemovesTheNamedReminders() async throws {
        let store = storeWithReminders()
        #expect(try await service(store).delete(ids: ["4A84"]) == 1)
        #expect(await store.storeCalls.last == .delete(id: "4A84-0002"))
    }

    @Test func aRejectedListMoveExplainsTheSharedListLimit() {
        let error = NSError(domain: "com.apple.reminderkit", code: -3002)
        #expect(throws: RemindersError.operationFailed(ReminderUpdateSave.moveRejectedMessage)) {
            try ReminderUpdateSave.save(isMoving: true) { throw error }
        }
    }

    @Test(arguments: [
        (false, "com.apple.reminderkit", -3002),
        (true, "OtherDomain", -3002),
        (true, "com.apple.reminderkit", -3001),
    ])
    func unrelatedSaveErrorsAreKept(input: (Bool, String, Int)) {
        let (isMoving, domain, code) = input
        let original = NSError(domain: domain, code: code, userInfo: [NSLocalizedDescriptionKey: "Original failure"])
        do {
            try ReminderUpdateSave.save(isMoving: isMoving) { throw original }
            Issue.record("Expected the original save failure")
        } catch {
            #expect(error as NSError === original)
        }
    }

    @Test(arguments: [true, false])
    func aSuccessfulSaveRunsOnce(isMoving: Bool) throws {
        var calls = 0
        try ReminderUpdateSave.save(isMoving: isMoving) { calls += 1 }
        #expect(calls == 1)
    }

    // MARK: Access

    @Test func authorizationStatusMapping() {
        #expect(RemindersAuthorizationStatus(eventKitStatus: .fullAccess) == .fullAccess)
        #expect(RemindersAuthorizationStatus(eventKitStatus: .writeOnly) == .writeOnly)
        #expect(RemindersAuthorizationStatus(eventKitStatus: .denied) == .denied)
        #expect(RemindersAuthorizationStatus(eventKitStatus: .restricted) == .restricted)
        #expect(RemindersAuthorizationStatus(eventKitStatus: .notDetermined) == .notDetermined)
        #expect(!RemindersAuthorizationStatus.writeOnly.isAuthorized)
        #expect(RemindersAuthorizationStatus.fullAccess.isAuthorized)
    }

    private static let everyAction: [RemindersArguments] = [
        RemindersArguments(action: .list),
        RemindersArguments(action: .add, title: "Milk"),
        RemindersArguments(action: .edit, id: "4A83", title: "Milk"),
        RemindersArguments(action: .complete, ids: ["4A83"]),
        RemindersArguments(action: .delete, ids: ["4A83"]),
        RemindersArguments(action: .listLists),
        RemindersArguments(action: .createList, listName: "Errands"),
        RemindersArguments(action: .renameList, listName: "Shopping", newName: "Food"),
        RemindersArguments(action: .deleteList, listName: "Shopping"),
    ]

    @Test func withoutAccessReturnsThePermissionMessage() async {
        let cases: [(RemindersAuthorizationStatus, Bool, String)] = [
            (.denied, true, RemindersError.accessDenied.message),
            (.restricted, true, RemindersError.accessDenied.message),
            (.writeOnly, true, RemindersError.writeOnlyAccess.message),
            (.notDetermined, false, RemindersError.accessDenied.message),
        ]
        for (status, grants, expected) in cases {
            for arguments in Self.everyAction {
                let store = StandInRemindersStore(status: status, grants: grants)
                let result = await RemindersHandler(service: service(store)).handle(arguments)
                #expect(result == RemindersResult(state: .failed, message: expected), "\(status) \(arguments.action)")
                #expect(await store.calls.first == .authorizationStatus)
                #expect(await store.storeCalls.isEmpty, "\(status) \(arguments.action)")
            }
        }
        #expect(RemindersError.accessDenied.message.contains("System Settings > Privacy & Security > Reminders"))
    }

    @Test func neverRequestsCalendarAccess() async throws {
        for arguments in Self.everyAction {
            let store = StandInRemindersStore(status: .notDetermined)
            _ = await RemindersHandler(service: service(store)).handle(arguments)
            let calls = await store.calls
            #expect(Array(calls.prefix(2)) == [.authorizationStatus, .requestFullAccess], "\(arguments.action)")
            #expect(calls.filter { $0 == .requestFullAccess }.count == 1)
        }

        // The EventKit store asks only for reminders: never events, and never the calendars'
        // write-only access.
        let source = try String(
            contentsOf: URL(fileURLWithPath: #filePath)
                .deletingLastPathComponent()
                .appendingPathComponent("../../Sources/JTDesktop/EventKitRemindersStore.swift")
                .standardizedFileURL,
            encoding: .utf8
        )
        #expect(source.contains("requestFullAccessToReminders"))
        #expect(source.contains("authorizationStatus(for: .reminder)"))
        for asksForCalendars in [
            "requestFullAccessToEvents", "requestWriteOnlyAccessToEvents", "requestAccess(to",
            "for: .event", "authorizationStatus(for: .event", "EKEvent(",
        ] {
            #expect(!source.contains(asksForCalendars), "\(asksForCalendars)")
        }
    }

    // MARK: What the model sees

    @Test func resultsGiveDaysAndTimesWithTheirOffset() throws {
        let timeZone = gmt(-4)
        let handler = RemindersHandler(service: service(StandInRemindersStore()), timeZone: timeZone)
        let day = try #require(calendar(in: timeZone).date(from: DateComponents(year: 2026, month: 7, day: 19)))
        let payload = handler.payload(ReminderItem(
            id: "R1", title: "Rent", notes: "",
            dueDate: day, dueDateIsAllDay: true,
            alarmDate: Date(timeIntervalSince1970: 1_784_368_800),
            listID: "AAAA-1111", listName: "Shopping"
        ))
        #expect(payload.due == "2026-07-19")
        #expect(payload.alarm == "2026-07-18T06:00:00-04:00")
        #expect(payload.notes == nil)

        let encoded = try DesktopToolResult.reminders(RemindersResult(
            state: .completed, message: "Added the reminder.", reminders: [payload]
        )).encodedString()
        #expect(encoded == #"{"message":"Added the reminder.","reminders":[{"alarm":"2026-07-18T06:00:00-04:00","completed":false,"due":"2026-07-19","id":"R1","list_id":"AAAA-1111","list_name":"Shopping","priority":"none","title":"Rent"}],"state":"completed"}"#)
    }

    @Test func theValidatorTakesOnlyDeclaredArguments() throws {
        let validator = DesktopToolCallValidator()
        #expect(try validator.validate(
            name: "reminders",
            arguments: #"{"action":"add","title":"Milk","list_name":"Shopping","due":"tomorrow"}"#
        ) == .reminders(RemindersArguments(action: .add, listName: "Shopping", title: "Milk", due: "tomorrow")))
        #expect(throws: DesktopToolValidationError.undeclaredArguments(["calendar"])) {
            _ = try validator.validate(name: "reminders", arguments: #"{"action":"list","calendar":"Work"}"#)
        }
        #expect(throws: DesktopToolValidationError.missingArguments(["action"])) {
            _ = try validator.validate(name: "reminders", arguments: #"{"title":"Milk"}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .reminders)) {
            _ = try validator.validate(name: "reminders", arguments: #"{"action":"remind"}"#)
        }
    }

    @Test func theExecutorHandsRemindersToItsHandler() async throws {
        let store = StandInRemindersStore()
        let executor = DesktopToolExecutor(remindersHandler: RemindersHandler(service: service(store)))
        let result = try await executor.execute(
            request: .reminders(RemindersArguments(action: .add, title: "Milk")),
            context: DesktopToolExecutionContext(resolvedApplications: [])
        )
        guard case .reminders(let value) = result else {
            Issue.record("Expected a reminders result")
            return
        }
        #expect(value.state == .completed)
        #expect(value.reminders?.first?.listName == "Reminders")
    }
}

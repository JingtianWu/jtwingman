import UserNotifications
import XCTest
@testable import HUD

/// A notification center that records what JT.app would post; nothing reaches the system.
@MainActor
private final class StandInNotificationCenter: HudNotificationCentering {
    var status: UNAuthorizationStatus = .authorized
    var grants = true
    var addFails = false
    private(set) var permissionRequests = 0
    private(set) var added: [HudNotificationRequest] = []
    private(set) var removed: [String] = []
    private(set) var delegateSet = false
    /// Runs while the permission is read, before the notification is added.
    var whileCheckingPermission: (@MainActor () -> Void)?

    func authorizationStatus() async -> UNAuthorizationStatus {
        whileCheckingPermission?()
        return status
    }

    func requestAuthorization() async throws -> Bool {
        permissionRequests += 1
        if grants { status = .authorized }
        return grants
    }

    func add(_ request: HudNotificationRequest) async throws {
        if addFails { throw CancellationError() }
        added.append(request)
    }

    func remove(identifiers: [String]) {
        removed += identifiers
    }

    func setDelegate(_: UNUserNotificationCenterDelegate) {
        delegateSet = true
    }
}

/// What a click asks of JT.app, in order: the HUD opened, and the page's calls.
private enum StandInPageCall: Equatable {
    case openHud
    case open(id: String, conversationId: String?)
    case openInbox
}

/// A page that records what a click asks of it; nothing is opened.
@MainActor
private final class StandInNoticesPage: HudNoticesPage {
    private(set) var calls: [StandInPageCall] = []

    func openHud() {
        calls.append(.openHud)
    }

    func open(_ id: String, _ conversationId: String?) {
        calls.append(.open(id: id, conversationId: conversationId))
    }

    func openInbox() {
        calls.append(.openInbox)
    }
}

@MainActor
final class HudNotificationsTests: XCTestCase {
    private lazy var center = StandInNotificationCenter()
    private var centerMade = false
    private var opened: [HudNotificationItem] = []
    private var inboxOpened = 0

    private func notifications(
        available: Bool = true, timeSensitive: Bool = false, started: Bool = true
    ) -> HudNotifications {
        let notifications = HudNotifications(available: available, hasTimeSensitiveEntitlement: timeSensitive) {
            [unowned self] in
            centerMade = true
            return center
        }
        notifications.onOpen = { [unowned self] item in opened.append(item) }
        notifications.onOpenInbox = { [unowned self] in inboxOpened += 1 }
        if started { notifications.start() }
        return notifications
    }

    private func item(
        _ id: String, conversation: String? = "thr_1", priority: HudNotificationPriority? = nil
    ) -> HudNotificationItem {
        HudNotificationItem(
            id: id, conversationId: conversation, title: "Research finished",
            body: "The report is ready.", priority: priority)
    }

    // MARK: - Posting

    func testAnItemIsPostedOnceWithItsText() async {
        let notifications = notifications()

        let first = await notifications.post(item("ntc_a"))
        let again = await notifications.post(item("ntc_a"))

        XCTAssertTrue(first)
        XCTAssertFalse(again)
        XCTAssertEqual(center.added.count, 1)
        XCTAssertEqual(center.added.first?.title, "Research finished")
        XCTAssertEqual(center.added.first?.body, "The report is ready.")
        XCTAssertTrue(center.added.first?.identifier.hasPrefix("jt-inbox-") ?? false)
        XCTAssertTrue(center.delegateSet)
    }

    func testDifferentItemsEachGetTheirOwnNotification() async {
        let notifications = notifications()

        await notifications.post(item("ntc_a"))
        await notifications.post(item("ntc_b"))

        XCTAssertEqual(center.added.count, 2)
        XCTAssertNotEqual(center.added[0].identifier, center.added[1].identifier)
    }

    func testAtMost64AreOpenAndTheOldestMakesRoom() async throws {
        let notifications = notifications()
        for index in 0..<64 {
            await notifications.post(item("ntc_\(index)"))
        }
        XCTAssertTrue(center.removed.isEmpty)
        let oldest = try XCTUnwrap(center.added.first?.identifier)

        await notifications.post(item("ntc_64"))

        XCTAssertEqual(center.added.count, 65)
        XCTAssertEqual(center.removed, [oldest])
        // The evicted one is gone: a click on it opens the inbox, not its item.
        notifications.clicked(identifier: oldest, opened: true)
        XCTAssertEqual(inboxOpened, 1)
        XCTAssertTrue(opened.isEmpty)
    }

    func testAReadItemsNotificationIsRemovedAndCanBePostedAgain() async throws {
        let notifications = notifications()
        await notifications.post(item("ntc_a"))
        let first = try XCTUnwrap(center.added.first?.identifier)

        notifications.remove(itemId: "ntc_a")

        XCTAssertEqual(center.removed, [first])
        let reposted = await notifications.post(item("ntc_a"))
        XCTAssertTrue(reposted)
        XCTAssertEqual(center.added.count, 2)
        XCTAssertNotEqual(center.added[1].identifier, first)
    }

    func testRemovingAnItemWithNoNotificationRemovesNothing() {
        let notifications = notifications()

        notifications.remove(itemId: "ntc_none")

        XCTAssertTrue(center.removed.isEmpty)
    }

    func testAnItemRemovedWhilePermissionIsCheckedIsNotPosted() async {
        let notifications = notifications()
        center.whileCheckingPermission = { notifications.remove(itemId: "ntc_a") }

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertFalse(posted)
        XCTAssertTrue(center.added.isEmpty)
    }

    func testAFailedPostLeavesNothingOpen() async {
        let notifications = notifications()
        center.addFails = true

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertFalse(posted)
        XCTAssertEqual(center.removed.count, 1)
        center.addFails = false
        let retried = await notifications.post(item("ntc_a"))
        XCTAssertTrue(retried)
    }

    func testNothingIsPostedBeforeStartAndStopRemovesWhatIsOpen() async throws {
        let notifications = notifications(started: false)
        let early = await notifications.post(item("ntc_a"))
        XCTAssertFalse(early)
        XCTAssertTrue(center.added.isEmpty)

        notifications.start()
        await notifications.post(item("ntc_b"))
        let open = try XCTUnwrap(center.added.first?.identifier)
        notifications.stop()

        XCTAssertEqual(center.removed, [open])
        let late = await notifications.post(item("ntc_c"))
        XCTAssertFalse(late)
        XCTAssertEqual(center.added.count, 1)
    }

    // MARK: - Permission

    func testPermissionIsAskedWhenUndeterminedAndThePostFollowsTheAnswer() async {
        let notifications = notifications()
        center.status = .notDetermined

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertTrue(posted)
        XCTAssertEqual(center.permissionRequests, 1)
        XCTAssertEqual(center.added.count, 1)
    }

    func testARefusedRequestPostsNothing() async {
        let notifications = notifications()
        center.status = .notDetermined
        center.grants = false

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertFalse(posted)
        XCTAssertEqual(center.permissionRequests, 1)
        XCTAssertTrue(center.added.isEmpty)
    }

    func testDeniedPermissionPostsNothingAndAsksNothing() async {
        let notifications = notifications()
        center.status = .denied

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertFalse(posted)
        XCTAssertEqual(center.permissionRequests, 0)
        XCTAssertTrue(center.added.isEmpty)
    }

    func testProvisionalPermissionPosts() async {
        let notifications = notifications()
        center.status = .provisional

        let posted = await notifications.post(item("ntc_a"))

        XCTAssertTrue(posted)
    }

    func testPermissionLabelsForThePage() async throws {
        XCTAssertEqual(HudNotifications.permissionLabel(for: .authorized), "granted")
        XCTAssertEqual(HudNotifications.permissionLabel(for: .provisional), "granted")
        XCTAssertEqual(HudNotifications.permissionLabel(for: .denied), "denied")
        XCTAssertEqual(HudNotifications.permissionLabel(for: .notDetermined), "notDetermined")
        let ephemeral = try XCTUnwrap(UNAuthorizationStatus(rawValue: 4))
        XCTAssertEqual(HudNotifications.permissionLabel(for: ephemeral), "notDetermined")

        center.status = .denied
        let permission = await notifications().permission()
        XCTAssertEqual(permission, "denied")
    }

    // MARK: - No bundle identity

    func testWithoutABundleIdentityNothingIsPostedAndTheCenterIsNeverTouched() async {
        let notifications = notifications(available: false)

        let posted = await notifications.post(item("ntc_a"))
        notifications.remove(itemId: "ntc_a")
        notifications.clicked(identifier: "jt-inbox-x", opened: true)
        let permission = await notifications.permission()
        notifications.stop()

        XCTAssertFalse(posted)
        XCTAssertNil(permission)
        XCTAssertFalse(centerMade)
    }

    // MARK: - Priority

    func testTimeSensitiveNeedsItsEntitlementAndOtherwiseIsActive() async {
        let without = notifications(timeSensitive: false)
        await without.post(item("ntc_a", priority: .timeSensitive))
        await without.post(item("ntc_b", priority: .passive))
        await without.post(item("ntc_c"))
        XCTAssertEqual(center.added.map(\.interruptionLevel), [.active, .passive, nil])

        center = StandInNotificationCenter()
        let with = notifications(timeSensitive: true)
        await with.post(item("ntc_a", priority: .timeSensitive))
        XCTAssertEqual(center.added.map(\.interruptionLevel), [.timeSensitive])
    }

    // MARK: - Clicks

    func testAClickOpensItsItemOnceAndRetiresTheNotification() async throws {
        let notifications = notifications()
        await notifications.post(item("ntc_a", conversation: "thr_7"))
        let identifier = try XCTUnwrap(center.added.first?.identifier)

        notifications.clicked(identifier: identifier, opened: true)

        XCTAssertEqual(opened.map(\.id), ["ntc_a"])
        XCTAssertEqual(opened.first?.conversationId, "thr_7")
        XCTAssertEqual(inboxOpened, 0)
        XCTAssertEqual(center.removed, [identifier])

        notifications.clicked(identifier: identifier, opened: true)
        XCTAssertEqual(opened.count, 1)
        XCTAssertEqual(inboxOpened, 1)
    }

    func testAClickOnAnExpiredNotificationOpensTheInbox() {
        let notifications = notifications()

        notifications.clicked(identifier: "jt-inbox-from-an-earlier-run", opened: true)

        XCTAssertEqual(inboxOpened, 1)
        XCTAssertTrue(opened.isEmpty)
    }

    func testADismissalOpensNothingButRetiresTheNotification() async throws {
        let notifications = notifications()
        await notifications.post(item("ntc_a"))
        let identifier = try XCTUnwrap(center.added.first?.identifier)

        notifications.clicked(identifier: identifier, opened: false)

        XCTAssertTrue(opened.isEmpty)
        XCTAssertEqual(inboxOpened, 0)
        XCTAssertEqual(center.removed, [identifier])
        let reposted = await notifications.post(item("ntc_a"))
        XCTAssertTrue(reposted)
    }

    func testAClickOpensTheHudThenTheItemsConversation() async throws {
        let notifications = notifications()
        let page = StandInNoticesPage()
        notifications.connect(openHud: { page.openHud() }, page: page)
        await notifications.post(item("ntc_a", conversation: "thr_7"))
        let identifier = try XCTUnwrap(center.added.first?.identifier)

        notifications.clicked(identifier: identifier, opened: true)

        XCTAssertEqual(page.calls, [.openHud, .open(id: "ntc_a", conversationId: "thr_7")])
        XCTAssertTrue(opened.isEmpty)
    }

    func testAClickOnAnItemWithNoConversationOpensTheHudThenTheItem() async throws {
        let notifications = notifications()
        let page = StandInNoticesPage()
        notifications.connect(openHud: { page.openHud() }, page: page)
        await notifications.post(item("ntc_a", conversation: nil))
        let identifier = try XCTUnwrap(center.added.first?.identifier)

        notifications.clicked(identifier: identifier, opened: true)

        XCTAssertEqual(page.calls, [.openHud, .open(id: "ntc_a", conversationId: nil)])
    }

    func testAClickOnAnExpiredNotificationOpensTheHudThenTheInbox() {
        let notifications = notifications()
        let page = StandInNoticesPage()
        notifications.connect(openHud: { page.openHud() }, page: page)

        notifications.clicked(identifier: "jt-inbox-from-an-earlier-run", opened: true)

        XCTAssertEqual(page.calls, [.openHud, .openInbox])
        XCTAssertEqual(inboxOpened, 0)
    }

    func testAClickOnAnotherAppsNotificationOpensNothing() {
        let notifications = notifications()

        notifications.clicked(identifier: "something-else", opened: true)

        XCTAssertTrue(opened.isEmpty)
        XCTAssertEqual(inboxOpened, 0)
    }

    // MARK: - Actions

    func testALateCleanupCannotRetireAReplacementForTheSameItem() throws {
        var actions = HudNotificationActions()
        let original = try XCTUnwrap(actions.begin(sourceIdentifier: "ntc_a", open: {}))
        XCTAssertNil(actions.begin(sourceIdentifier: "ntc_a", open: {}))
        XCTAssertEqual(actions.stop(), [original.identifier])
        let replacement = try XCTUnwrap(actions.begin(sourceIdentifier: "ntc_a", open: {}))

        XCTAssertNotEqual(replacement.identifier, original.identifier)
        XCTAssertEqual(actions.finish(identifier: original.identifier, sent: true), [original.identifier])
        XCTAssertTrue(actions.contains(replacement.identifier))
        XCTAssertEqual(actions.finish(identifier: replacement.identifier, sent: true), [])
    }

    func testBoundedActionsEvictOnlyTheOldest() throws {
        var actions = HudNotificationActions()
        let first = try XCTUnwrap(actions.begin(sourceIdentifier: "first", open: {}))
        for index in 1..<64 {
            let admission = try XCTUnwrap(actions.begin(sourceIdentifier: "ntc_\(index)", open: {}))
            XCTAssertEqual(admission.retired, [])
        }
        let next = try XCTUnwrap(actions.begin(sourceIdentifier: "next", open: {}))

        XCTAssertEqual(next.retired, [first.identifier])
        XCTAssertFalse(actions.contains(first.identifier))
        XCTAssertTrue(actions.contains(next.identifier))
    }

    // MARK: - The page's requests

    func testPageRequestsAreParsed() {
        XCTAssertEqual(HudNotificationPage.request(from: ["type": "status"]), .status)
        XCTAssertEqual(HudNotificationPage.request(from: ["type": "remove", "id": "ntc_a"]), .remove(itemId: "ntc_a"))
        XCTAssertEqual(
            HudNotificationPage.request(from: [
                "type": "post", "id": "ntc_a", "title": "Research finished", "body": "Done.",
                "conversationId": "thr_1", "priority": "timeSensitive",
            ]),
            .post(HudNotificationItem(
                id: "ntc_a", conversationId: "thr_1", title: "Research finished", body: "Done.",
                priority: .timeSensitive)))
        XCTAssertEqual(
            HudNotificationPage.request(from: ["type": "post", "id": "ntc_a", "title": "Reminder", "body": ""]),
            .post(HudNotificationItem(id: "ntc_a", conversationId: nil, title: "Reminder", body: "", priority: nil)))
        XCTAssertEqual(
            HudNotificationPage.request(from: [
                "type": "post", "id": "ntc_a", "title": "Reminder", "body": "",
                "conversationId": NSNull(), "priority": NSNull(),
            ]),
            .post(HudNotificationItem(id: "ntc_a", conversationId: nil, title: "Reminder", body: "", priority: nil)))
    }

    func testMalformedPageRequestsAreRejected() {
        let invalid: [Any] = [
            "status",
            ["type": "unknown"],
            ["type": "remove"],
            ["type": "remove", "id": ""],
            ["type": "remove", "id": String(repeating: "n", count: 129)],
            ["type": "post", "title": "T", "body": "B"],
            ["type": "post", "id": "ntc_a", "body": "B"],
            ["type": "post", "id": "ntc_a", "title": "", "body": "B"],
            ["type": "post", "id": "ntc_a", "title": "T"],
            ["type": "post", "id": "ntc_a", "title": "T", "body": "B", "conversationId": 7],
            ["type": "post", "id": "ntc_a", "title": "T", "body": "B", "conversationId": ""],
            ["type": "post", "id": "ntc_a", "title": "T", "body": "B", "priority": "urgent"],
        ]
        for body in invalid {
            XCTAssertNil(HudNotificationPage.request(from: body), "\(body)")
        }
    }
}

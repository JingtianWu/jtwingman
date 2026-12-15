import AppKit
import Foundation
import Security
import UserNotifications
import WebKit

/// How strongly a notification asks for attention. Time Sensitive breaks through Focus and needs
/// its entitlement; without it the notification is posted as active.
enum HudNotificationPriority: String {
    case passive
    case active
    case timeSensitive
}

/// One inbox item the page asks JT.app to show. JT's code wrote its text; the shell only shows it.
struct HudNotificationItem: Equatable {
    let id: String
    let conversationId: String?
    let title: String
    let body: String
    let priority: HudNotificationPriority?
}

/// A notification as it is handed to the system.
struct HudNotificationRequest: Equatable {
    let identifier: String
    let title: String
    let body: String
    let interruptionLevel: UNNotificationInterruptionLevel?
}

/// The system's notification center. Tests give their own, so they never post or ask for permission.
@MainActor
protocol HudNotificationCentering: AnyObject {
    func authorizationStatus() async -> UNAuthorizationStatus
    func requestAuthorization() async throws -> Bool
    func add(_ request: HudNotificationRequest) async throws
    func remove(identifiers: [String])
    func setDelegate(_ delegate: UNUserNotificationCenterDelegate)
}

/// The notification center of JT.app.
@MainActor
final class HudLiveNotificationCenter: HudNotificationCentering {
    private let center = UNUserNotificationCenter.current()

    func authorizationStatus() async -> UNAuthorizationStatus {
        await center.notificationSettings().authorizationStatus
    }

    /// Banners only: the HUD makes no sounds and has no Dock icon to badge.
    func requestAuthorization() async throws -> Bool {
        try await center.requestAuthorization(options: [.alert])
    }

    func add(_ request: HudNotificationRequest) async throws {
        let content = UNMutableNotificationContent()
        content.title = request.title
        content.body = request.body
        if let level = request.interruptionLevel {
            content.interruptionLevel = level
        }
        let notification = UNNotificationRequest(identifier: request.identifier, content: content, trigger: nil)
        let center = center
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            // Permission reads do not cancel with their caller; retire its effect before enqueueing.
            guard !Task.isCancelled else {
                continuation.resume(throwing: CancellationError())
                return
            }
            center.add(notification) { error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume()
                }
            }
        }
    }

    func remove(identifiers: [String]) {
        guard !identifiers.isEmpty else { return }
        center.removePendingNotificationRequests(withIdentifiers: identifiers)
        center.removeDeliveredNotifications(withIdentifiers: identifiers)
    }

    func setDelegate(_ delegate: UNUserNotificationCenterDelegate) {
        center.delegate = delegate
    }
}

/// The open notifications and what a click on each opens, one per inbox item and at most 64. Each
/// post owns a fresh system identifier, so a late cleanup of one never removes its replacement.
struct HudNotificationActions {
    static let identifierPrefix = "jt-inbox-"
    static let maximumActions = 64

    private struct Action {
        let sourceIdentifier: String
        let open: () -> Void
    }

    private var actions: [String: Action] = [:]
    private var actionOrder: [String] = []

    /// A new system identifier for the item, and the identifiers retired to make room; nil when
    /// the item already has a notification.
    mutating func begin(sourceIdentifier: String, open: @escaping () -> Void)
        -> (identifier: String, retired: [String])?
    {
        guard !actions.values.contains(where: { $0.sourceIdentifier == sourceIdentifier }) else { return nil }
        // Actions keep what to open, not windows. Retire the matching system notification when
        // bounding the queue, so eviction leaves no dead notification behind.
        let retired = actionOrder.count >= Self.maximumActions ? retire([actionOrder[0]]) : []
        let requestIdentifier = "\(Self.identifierPrefix)\(UUID().uuidString)"
        actions[requestIdentifier] = Action(sourceIdentifier: sourceIdentifier, open: open)
        actionOrder.append(requestIdentifier)
        return (requestIdentifier, retired)
    }

    func contains(_ identifier: String) -> Bool {
        actions[identifier] != nil
    }

    func openAction(for identifier: String) -> (() -> Void)? {
        actions[identifier]?.open
    }

    /// The identifiers to remove once the system has the notification or refused it.
    mutating func finish(identifier: String, sent: Bool) -> [String] {
        // The add can complete after the item was retired; then its notification goes too.
        sent && contains(identifier) ? [] : retire([identifier])
    }

    /// Retires the item's notification, as when it was read, heard or resolved.
    mutating func retire(sourceIdentifier: String) -> [String] {
        retire(actionOrder.filter { actions[$0]?.sourceIdentifier == sourceIdentifier })
    }

    mutating func retire(_ identifiers: [String]) -> [String] {
        let removed = Set(identifiers)
        actionOrder.removeAll { removed.contains($0) }
        for identifier in identifiers {
            actions.removeValue(forKey: identifier)
        }
        return identifiers
    }

    mutating func stop() -> [String] {
        retire(actionOrder)
    }
}

/// The page's `window.hudNotices`, which a click on a notification opens.
@MainActor
protocol HudNoticesPage: AnyObject {
    /// Opens the item, on its conversation when it has one.
    func open(_ id: String, _ conversationId: String?)
    func openInbox()
}

/// JT.app's notifications for inbox items: posted only with a bundle identity and the user's
/// permission (asked the first time one is needed), one per item, at most 64 open, removed when the
/// item no longer needs one. A click opens the item; a click on one JT no longer knows opens the inbox.
@MainActor
final class HudNotifications: NSObject, UNUserNotificationCenterDelegate {
    static let shared = HudNotifications()

    /// A click on an item's notification: open the HUD on it.
    var onOpen: ((HudNotificationItem) -> Void)?
    /// A click on a notification whose item JT no longer has open: open the inbox.
    var onOpenInbox: (() -> Void)?

    /// Only a process with a bundle identity may touch the notification center: without one,
    /// `UNUserNotificationCenter.current()` aborts, as in `swift build` development runs.
    nonisolated static var centerAvailable: Bool {
        Bundle.main.bundleIdentifier != nil
    }

    nonisolated static let timeSensitiveEntitlement: Bool = {
        guard let task = SecTaskCreateFromSelf(nil) else { return false }
        let key = "com.apple.developer.usernotifications.time-sensitive" as CFString
        guard let value = SecTaskCopyValueForEntitlement(task, key, nil) else { return false }
        return (value as? Bool) == true
    }()

    private let available: Bool
    private let hasTimeSensitiveEntitlement: Bool
    private let makeCenter: @MainActor () -> HudNotificationCentering
    private lazy var center: HudNotificationCentering = makeCenter()
    private var actions = HudNotificationActions()
    private var isRunning = false

    init(
        available: Bool = HudNotifications.centerAvailable,
        hasTimeSensitiveEntitlement: Bool = HudNotifications.timeSensitiveEntitlement,
        center: @escaping @MainActor () -> HudNotificationCentering = { HudLiveNotificationCenter() }
    ) {
        self.available = available
        self.hasTimeSensitiveEntitlement = hasTimeSensitiveEntitlement
        makeCenter = center
        super.init()
    }

    /// A click opens the HUD, then the item on the page; a click on a notification JT no longer
    /// knows opens the HUD, then the inbox. The page is held weakly.
    func connect(openHud: @escaping @MainActor () -> Void, page: HudNoticesPage) {
        onOpen = { [weak page] item in
            openHud()
            page?.open(item.id, item.conversationId)
        }
        onOpenInbox = { [weak page] in
            openHud()
            page?.openInbox()
        }
    }

    func start() {
        guard available else { return }
        center.setDelegate(self)
        isRunning = true
    }

    func stop() {
        isRunning = false
        remove(actions.stop())
    }

    /// Posts the item's notification unless it already has one; true when the system took it.
    @discardableResult
    func post(_ item: HudNotificationItem) async -> Bool {
        guard isRunning else { return false }
        guard let admission = actions.begin(
            sourceIdentifier: item.id,
            open: { [weak self] in self?.onOpen?(item) })
        else { return false }
        remove(admission.retired)
        let sent = await send(item, identifier: admission.identifier) { [weak self] in
            self?.actions.contains(admission.identifier) ?? false
        }
        remove(actions.finish(identifier: admission.identifier, sent: sent))
        return sent
    }

    /// Removes the item's notification: it was read, heard or resolved.
    func remove(itemId: String) {
        remove(actions.retire(sourceIdentifier: itemId))
    }

    /// The permission as the page shows it, or nil when JT.app cannot post at all.
    func permission() async -> String? {
        guard available else { return nil }
        return Self.permissionLabel(for: await center.authorizationStatus())
    }

    static func permissionLabel(for status: UNAuthorizationStatus) -> String {
        switch status {
        case .authorized, .provisional:
            "granted"
        case .denied:
            "denied"
        case .notDetermined:
            "notDetermined"
        default:
            // Ephemeral cannot occur on macOS; this and future cases offer the request instead of
            // claiming access.
            "notDetermined"
        }
    }

    static func isAuthorized(_ status: UNAuthorizationStatus) -> Bool {
        status == .authorized || status == .provisional
    }

    /// What the system shows for a priority: Time Sensitive only with its entitlement.
    func interruptionLevel(for priority: HudNotificationPriority?) -> UNNotificationInterruptionLevel? {
        switch priority {
        case nil:
            nil
        case .passive:
            .passive
        case .active:
            .active
        case .timeSensitive:
            hasTimeSensitiveEntitlement ? .timeSensitive : .active
        }
    }

    /// A click on a notification, or its dismissal.
    func clicked(identifier: String, opened: Bool) {
        if opened, identifier.hasPrefix(HudNotificationActions.identifierPrefix) {
            if let open = actions.openAction(for: identifier) {
                open()
            } else {
                onOpenInbox?()
            }
        }
        remove(actions.retire([identifier]))
    }

    private func send(
        _ item: HudNotificationItem, identifier: String, isCurrent: () -> Bool
    ) async -> Bool {
        let status = await center.authorizationStatus()
        guard !Task.isCancelled else { return false }
        if status == .notDetermined {
            let granted = try? await center.requestAuthorization()
            guard !Task.isCancelled else { return false }
            if granted != true {
                log("notification permission denied (request)")
                return false
            }
        } else if !Self.isAuthorized(status) {
            log("notification permission denied status=\(status.rawValue)")
            return false
        }
        let request = HudNotificationRequest(
            identifier: identifier,
            title: item.title,
            body: item.body,
            interruptionLevel: interruptionLevel(for: item.priority))
        guard isCurrent() else { return false }
        do {
            try await center.add(request)
            return true
        } catch {
            log("notification send failed: \(error.localizedDescription)")
            return false
        }
    }

    private func remove(_ identifiers: [String]) {
        guard !identifiers.isEmpty, available else { return }
        center.remove(identifiers: identifiers)
    }

    nonisolated func userNotificationCenter(
        _: UNUserNotificationCenter,
        willPresent _: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        // Shown while JT is in front too: the page asks only when the item is not in view.
        completionHandler([.banner, .list])
    }

    nonisolated func userNotificationCenter(
        _: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        let identifier = response.notification.request.identifier
        let opened = response.actionIdentifier == UNNotificationDefaultActionIdentifier
        await clicked(identifier: identifier, opened: opened)
    }
}

/// What the page asks of JT.app's notifications.
enum HudNotificationPageRequest: Equatable {
    /// The permission, so the page can say when notifications are off.
    case status
    case post(HudNotificationItem)
    /// The item was read, heard or resolved.
    case remove(itemId: String)
}

/// The page's `notification` messages: `{type: "status"}`, `{type: "post", id, title, body,
/// conversationId?, priority?}` and `{type: "remove", id}`. Each is answered with `{ok: true}`
/// (`permission` for status, `posted` for post) or `{ok: false, error}`.
@MainActor
final class HudNotificationPage: NSObject, WKScriptMessageHandlerWithReply {
    static let name = "notification"
    private static let maximumIdLength = 128

    private let page: URL
    private let notifications: HudNotifications

    init(page: URL, notifications: HudNotifications) {
        self.page = page
        self.notifications = notifications
    }

    static func request(from body: Any) -> HudNotificationPageRequest? {
        guard let payload = body as? [String: Any], let type = payload["type"] as? String else { return nil }
        switch type {
        case "status":
            return .status
        case "post":
            guard let id = validId(payload["id"]),
                  let title = payload["title"] as? String, !title.isEmpty,
                  let body = payload["body"] as? String
            else { return nil }
            // An item with no conversation may send null for it, as the inbox's records do.
            var conversationId: String?
            if let value = payload["conversationId"], !(value is NSNull) {
                guard let valid = validId(value) else { return nil }
                conversationId = valid
            }
            var priority: HudNotificationPriority?
            if let value = payload["priority"], !(value is NSNull) {
                guard let valid = (value as? String).flatMap(HudNotificationPriority.init(rawValue:)) else { return nil }
                priority = valid
            }
            return .post(HudNotificationItem(
                id: id, conversationId: conversationId, title: title, body: body, priority: priority))
        case "remove":
            return validId(payload["id"]).map { .remove(itemId: $0) }
        default:
            return nil
        }
    }

    private static func validId(_ value: Any?) -> String? {
        guard let id = value as? String, !id.isEmpty, id.count <= maximumIdLength else { return nil }
        return id
    }

    func userContentController(
        _: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor (Any?, String?) -> Void
    ) {
        guard message.name == Self.name,
              message.frameInfo.isMainFrame,
              HudExternalLinks.isTrustedSource(message.frameInfo.request.url, page: page),
              let request = Self.request(from: message.body)
        else {
            replyHandler(["ok": false, "error": "Invalid notification request"], nil)
            return
        }
        switch request {
        case .status:
            Task { [notifications] in
                if let permission = await notifications.permission() {
                    replyHandler(["ok": true, "permission": permission], nil)
                } else {
                    replyHandler(["ok": false, "error": "Notifications need JT.app"], nil)
                }
            }
        case let .post(item):
            Task { [notifications] in
                let posted = await notifications.post(item)
                replyHandler(["ok": true, "posted": posted], nil)
            }
        case let .remove(itemId):
            notifications.remove(itemId: itemId)
            replyHandler(["ok": true], nil)
        }
    }
}

import AppKit
import Foundation

enum LiteralTextPasteboardRestoration: String, Sendable {
    case restored
    case skippedConcurrentChange = "skipped_concurrent_change"
}

enum LiteralTextPasteboardError: LocalizedError {
    case unreadableItem(String)
    case stagingFailed
    case restorationFailed

    var errorDescription: String? {
        switch self {
        case .unreadableItem(let type):
            "The current pasteboard contains unreadable data for type \(type)."
        case .stagingFailed:
            "The literal text could not be staged on the pasteboard."
        case .restorationFailed:
            "The prior pasteboard contents could not be restored."
        }
    }
}

enum LiteralTextPasteboard {
    private struct ItemSnapshot {
        let values: [(type: NSPasteboard.PasteboardType, data: Data)]
    }

    private static let lock = NSLock()

    static func dispatch<T>(
        _ text: String,
        pasteboard: NSPasteboard = .general,
        action: () throws -> T
    ) throws -> (value: T, restoration: LiteralTextPasteboardRestoration) {
        lock.lock()
        defer { lock.unlock() }

        let snapshot = try capture(pasteboard)
        pasteboard.clearContents()
        guard pasteboard.setString(text, forType: .string) else {
            _ = try? restore(snapshot, to: pasteboard)
            throw LiteralTextPasteboardError.stagingFailed
        }
        let stagedChangeCount = pasteboard.changeCount

        let value: T
        do {
            value = try action()
        } catch {
            if pasteboard.changeCount == stagedChangeCount {
                _ = try? restore(snapshot, to: pasteboard)
            }
            throw error
        }

        // Paste handlers may fetch their payload after the key-up event.
        Thread.sleep(forTimeInterval: 0.150)
        guard pasteboard.changeCount == stagedChangeCount else {
            return (value, .skippedConcurrentChange)
        }
        try restore(snapshot, to: pasteboard)
        return (value, .restored)
    }

    private static func capture(
        _ pasteboard: NSPasteboard
    ) throws -> [ItemSnapshot] {
        try (pasteboard.pasteboardItems ?? []).map { item in
            let values = try item.types.map { type in
                guard let data = item.data(forType: type) else {
                    throw LiteralTextPasteboardError.unreadableItem(
                        type.rawValue
                    )
                }
                return (type, data)
            }
            return ItemSnapshot(values: values)
        }
    }

    @discardableResult
    private static func restore(
        _ snapshot: [ItemSnapshot],
        to pasteboard: NSPasteboard
    ) throws -> Bool {
        pasteboard.clearContents()
        guard !snapshot.isEmpty else {
            return true
        }
        let items = snapshot.map { snapshotItem in
            let item = NSPasteboardItem()
            for value in snapshotItem.values {
                item.setData(value.data, forType: value.type)
            }
            return item
        }
        guard pasteboard.writeObjects(items) else {
            throw LiteralTextPasteboardError.restorationFailed
        }
        return true
    }
}

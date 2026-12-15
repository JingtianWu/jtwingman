import AppKit
import WebKit

final class HudWebView: WKWebView {
    private static let hiddenContextMenuIdentifiers: Set<String> = [
        "WKMenuItemIdentifierReload",
        "WKMenuItemIdentifierOpenLinkInNewWindow",
        "WKMenuItemIdentifierOpenImageInNewWindow",
        "WKMenuItemIdentifierOpenMediaInNewWindow",
        "WKMenuItemIdentifierOpenFrameInNewWindow",
        "WKMenuItemIdentifierDownloadLinkedFile",
        "WKMenuItemIdentifierDownloadImage",
        "WKMenuItemIdentifierDownloadMedia",
        // A video's full screen and viewer need element full screen, which cannot show from the panel.
        "WKMenuItemIdentifierToggleFullScreen",
        "WKMenuItemIdentifierToggleVideoViewer",
    ]

    /// A click acts at once even while another window holds the keyboard, as on the edge bars.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// A drag is over the page. Its end comes here once the drop has been handed to the page;
    /// another app's mouse-up can arrive before that.
    private(set) var hostsDrag = false
    var onDragEnded: (() -> Void)?

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        hostsDrag = true
        return super.draggingEntered(sender)
    }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        hostsDrag = false
        super.draggingExited(sender)
    }

    // Neither the web view nor NSView implements this, so there is nothing to pass on.
    override func draggingEnded(_ sender: NSDraggingInfo) {
        hostsDrag = false
        onDragEnded?()
    }

    override func willOpenMenu(_ menu: NSMenu, with event: NSEvent) {
        super.willOpenMenu(menu, with: event)
        let items = Self.filteredContextMenuItems(menu.items)
        menu.removeAllItems()
        for item in items {
            menu.addItem(item)
        }
    }

    static func filteredContextMenuItems(_ items: [NSMenuItem]) -> [NSMenuItem] {
        var filtered: [NSMenuItem] = []
        for item in items where !Self.hiddenContextMenuIdentifiers.contains(item.identifier?.rawValue ?? "") {
            if item.isSeparatorItem, filtered.last?.isSeparatorItem != false {
                continue
            }
            filtered.append(item)
        }
        if filtered.last?.isSeparatorItem == true {
            filtered.removeLast()
        }
        return filtered
    }
}

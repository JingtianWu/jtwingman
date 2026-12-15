import AppKit
import Foundation
@testable import HUD

extension HudAttachmentFiles {
    /// Attachments for a panel under test; nothing is stored there.
    @MainActor
    static func forTests() -> HudAttachmentFiles {
        HudAttachmentFiles(root: FileManager.default.temporaryDirectory, page: URL(string: "about:blank")!)
    }
}

/// A panel that records being ordered in and out but never reaches the display: tests that need
/// a visible window run on the user's Mac and must put nothing on its screen.
final class OffScreenPanel: NSPanel {
    private var shown = false

    override var isVisible: Bool { shown }
    override func orderFrontRegardless() { shown = true }
    override func orderFront(_ sender: Any?) { shown = true }
    override func makeKeyAndOrderFront(_ sender: Any?) { shown = true }
    override func orderOut(_ sender: Any?) { shown = false }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) { shown = place != .out }
}

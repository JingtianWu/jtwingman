import Foundation

/// Transient display state, independent of the conversation and voice session.
struct HudPresentation {
    private(set) var panelsOpen = false
    /// A dialog is open in the page: the whole window is the dialog's, and the display around it
    /// is dimmed.
    private(set) var modalOpen = false
    /// A drag onto the bar opened the panels, and the drag goes on.
    private(set) var dragOpen = false

    mutating func openPanels() { panelsOpen = true }
    mutating func collapsePanels() {
        panelsOpen = false
        dragOpen = false
    }
    mutating func setModalOpen(_ open: Bool) { modalOpen = open }
    mutating func setDragOpen(_ open: Bool) { dragOpen = open && panelsOpen }
}

struct HudPagePresentation: Encodable {
    let panelsOpen: Bool
    let dragOpen: Bool
}

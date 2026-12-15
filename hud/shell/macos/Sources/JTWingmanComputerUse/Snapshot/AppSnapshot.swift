import ApplicationServices
import CoreGraphics
import Foundation

final class ElementRecord {
    let index: Int
    let identifier: String?
    let element: AXUIElement?
    let localFrame: CGRect?
    let role: String?
    let label: String?
    let value: String?
    let depth: Int?
    let parentIndex: Int?
    let enabled: Bool?
    let rawActions: [String]
    let prettyActions: [String]
    let isSyntheticText: Bool
    let isValueSettable: Bool

    init(
        index: Int,
        identifier: String?,
        element: AXUIElement?,
        localFrame: CGRect?,
        role: String? = nil,
        label: String? = nil,
        value: String? = nil,
        depth: Int? = nil,
        parentIndex: Int? = nil,
        enabled: Bool? = nil,
        rawActions: [String],
        prettyActions: [String],
        isSyntheticText: Bool = false,
        isValueSettable: Bool = false
    ) {
        self.index = index
        self.identifier = identifier
        self.element = element
        self.localFrame = localFrame
        self.role = role
        self.label = label
        self.value = value
        self.depth = depth
        self.parentIndex = parentIndex
        self.enabled = enabled
        self.rawActions = rawActions
        self.prettyActions = prettyActions
        self.isSyntheticText = isSyntheticText
        self.isValueSettable = isValueSettable
    }

    func rawAction(matching requestedAction: String) -> String? {
        if let exact = rawActions.first(where: { $0.caseInsensitiveCompare(requestedAction) == .orderedSame }) {
            return exact
        }

        if let cleaned = rawActions.first(where: {
            cleanActionName($0).caseInsensitiveCompare(requestedAction) == .orderedSame
        }) {
            return cleaned
        }

        return zip(rawActions, prettyActions)
            .first { $0.1.caseInsensitiveCompare(requestedAction) == .orderedSame }?
            .0
    }
}

struct CoordinateAXNode {
    let element: AXUIElement?
    let localFrame: CGRect?
    let parentIndex: Int?
    let enabled: Bool?
    let supportsPrimaryAction: Bool
    var childrenFullyRepresented: Bool

    init(
        element: AXUIElement?,
        localFrame: CGRect?,
        parentIndex: Int?,
        enabled: Bool?,
        supportsPrimaryAction: Bool,
        childrenFullyRepresented: Bool = true
    ) {
        self.element = element
        self.localFrame = localFrame
        self.parentIndex = parentIndex
        self.enabled = enabled
        self.supportsPrimaryAction = supportsPrimaryAction
        self.childrenFullyRepresented = childrenFullyRepresented
    }
}

let snapshotTextDefaultCharacterLimit = 500

public struct AppSnapshot {
    public let app: RunningAppDescriptor
    public let windowTitle: String?
    public internal(set) var windowBounds: CGRect?
    // The image may cover multiple windows; input still targets one exact window.
    let captureBounds: CGRect?
    let applicationWindows: [SnapshotWindowRecord]
    var targetWindowID: CGWindowID?
    var targetWindowLayer: Int?
    public let screenshotPNGData: Data?
    public let screenshotPixelSize: CGSize?
    let screenshotCaptureDiagnostic: String?
    let elementFramesMatchScreenshot: Bool
    let accessibilityTreeTruncationReason: AccessibilityTreeTruncationReason?
    let treeLines: [String]
    let computerUseTreeLines: [String]?
    let focusedSummary: String?
    let computerUseFocusedSummary: String?
    let focusedElement: AXUIElement?
    let selectedText: String?
    let selectedElementSummaries: [String]
    let computerUseSelectedElementSummaries: [String]
    var elements: [Int: ElementRecord]
    var coordinateNodes: [CoordinateAXNode]

    init(
        app: RunningAppDescriptor,
        windowTitle: String?,
        windowBounds: CGRect?,
        targetWindowID: CGWindowID?,
        targetWindowLayer: Int?,
        captureBounds: CGRect? = nil,
        applicationWindows: [SnapshotWindowRecord] = [],
        screenshotPNGData: Data? = nil,
        screenshotPixelSize: CGSize? = nil,
        screenshotCaptureDiagnostic: String? = nil,
        elementFramesMatchScreenshot: Bool = true,
        accessibilityTreeTruncationReason: AccessibilityTreeTruncationReason? = nil,
        treeLines: [String],
        computerUseTreeLines: [String]? = nil,
        focusedSummary: String?,
        computerUseFocusedSummary: String? = nil,
        focusedElement: AXUIElement?,
        selectedText: String?,
        selectedElementSummaries: [String] = [],
        computerUseSelectedElementSummaries: [String] = [],
        elements: [Int: ElementRecord],
        coordinateNodes: [CoordinateAXNode] = []
    ) {
        self.app = app
        self.windowTitle = windowTitle
        self.windowBounds = windowBounds
        self.captureBounds = captureBounds ?? windowBounds
        self.applicationWindows = applicationWindows
        self.targetWindowID = targetWindowID
        self.targetWindowLayer = targetWindowLayer
        self.screenshotPNGData = screenshotPNGData
        self.screenshotPixelSize = screenshotPixelSize
        self.screenshotCaptureDiagnostic = screenshotCaptureDiagnostic
        self.elementFramesMatchScreenshot = elementFramesMatchScreenshot
        self.accessibilityTreeTruncationReason = accessibilityTreeTruncationReason
        self.treeLines = treeLines
        self.computerUseTreeLines = computerUseTreeLines
        self.focusedSummary = focusedSummary
        self.computerUseFocusedSummary = computerUseFocusedSummary
        self.focusedElement = focusedElement
        self.selectedText = selectedText
        self.selectedElementSummaries = selectedElementSummaries
        self.computerUseSelectedElementSummaries = computerUseSelectedElementSummaries
        self.elements = elements
        self.coordinateNodes = coordinateNodes
    }

    public var renderedText: String {
        var lines: [String] = []
        let displayTitle = displayWindowTitle(windowTitle, appName: app.name)
        let appReference = app.bundleIdentifier ?? app.name

        lines.append("App=\(appReference) (pid \(app.pid))")
        lines.append("Window: \(quoted(displayTitle)), App: \(app.name).")
        lines.append(contentsOf: treeLines)

        if !selectedElementSummaries.isEmpty {
            lines.append("")
            if selectedElementSummaries.count == 1 {
                lines.append("Selected UI element: \(selectedElementSummaries[0]).")
            } else {
                let joined = selectedElementSummaries.joined(separator: "; ")
                lines.append("Selected UI elements: \(joined).")
            }
        }

        if let selectedText, !selectedText.isEmpty {
            lines.append("")
            lines.append("Selected text: [\(selectedText)]")
        } else if let focusedSummary {
            lines.append("")
            lines.append("The focused UI element is \(focusedSummary).")
        }

        return lines.joined(separator: "\n")
    }
}

func resolveLocalFrame(of element: AXUIElement, windowBounds: CGRect?) -> CGRect? {
    currentAXSnapshotReadCache()?.prefetchAttributes(
        of: element,
        attributes: [kAXPositionAttribute as String, kAXSizeAttribute as String]
    )
    guard let positionValue = attributeValue(of: element, attribute: kAXPositionAttribute as String),
          let sizeValue = attributeValue(of: element, attribute: kAXSizeAttribute as String),
          CFGetTypeID(positionValue) == AXValueGetTypeID(),
          CFGetTypeID(sizeValue) == AXValueGetTypeID()
    else {
        return nil
    }

    let positionAXValue = positionValue as! AXValue
    let sizeAXValue = sizeValue as! AXValue
    var position = CGPoint.zero
    var size = CGSize.zero
    guard AXValueGetValue(positionAXValue, .cgPoint, &position), AXValueGetValue(sizeAXValue, .cgSize, &size) else {
        return nil
    }

    let frame = CGRect(origin: position, size: size)

    guard let windowBounds else {
        return frame
    }

    return windowRelativeFrame(elementFrame: frame, windowBounds: windowBounds)
}

func sanitizeText(_ value: String, characterLimit: Int? = snapshotTextDefaultCharacterLimit) -> String {
    let collapsed = value
        .replacingOccurrences(of: "\n", with: "\\n")
        .trimmingCharacters(in: .whitespacesAndNewlines)

    if let characterLimit, characterLimit >= 0, collapsed.count > characterLimit {
        return String(collapsed.prefix(characterLimit)) + "..."
    }

    return collapsed
}

func displayWindowTitle(_ value: String?, appName: String) -> String {
    guard let value, !value.isEmpty else {
        return appName
    }

    if value.hasPrefix("\(appName) \u{2013}") {
        return appName
    }

    return value
}

func quoted(_ value: String) -> String {
    "\"\(value)\""
}

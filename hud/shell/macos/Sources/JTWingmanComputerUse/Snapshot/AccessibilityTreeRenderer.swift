import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

private let compactGenericActionTargetMaxWidth: CGFloat = 240
private let compactGenericActionTargetMaxHeight: CGFloat = 120

struct RenderContext {
    let windowBounds: CGRect?
    let focusedElement: AXUIElement?
    let textCharacterLimit: Int?
    let deadline: ContinuousClock.Instant?

    init(
        windowBounds: CGRect?,
        focusedElement: AXUIElement?,
        textCharacterLimit: Int?,
        deadline: ContinuousClock.Instant? = nil
    ) {
        self.windowBounds = windowBounds
        self.focusedElement = focusedElement
        self.textCharacterLimit = textCharacterLimit
        self.deadline = deadline
    }
}

let rendererScalarAttributes = [
    kAXRoleAttribute as String,
    kAXSubroleAttribute as String,
    kAXRoleDescriptionAttribute as String,
    kAXTitleAttribute as String,
    kAXDescriptionAttribute as String,
    kAXHelpAttribute as String,
    kAXValueAttribute as String,
    kAXIdentifierAttribute as String,
    "AXPlaceholderValue",
    "AXPlaceholder",
    kAXURLAttribute as String,
    kAXSelectedAttribute as String,
    kAXExpandedAttribute as String,
    kAXEnabledAttribute as String,
    kAXParentAttribute as String,
]

struct AXRowTraversalResult {
    let rows: [AXUIElement]
    let totalCount: Int
}

private struct ChildTraversalResult {
    let elements: [AXUIElement]
    let rows: AXRowTraversalResult
}

struct TreeRenderer {
    let context: RenderContext
    var nextIndex = 0
    var visitedNodeCount = 0
    var lines: [String] = []
    var computerUseLines: [String] = []
    var records: [Int: ElementRecord] = [:]
    var coordinateNodes: [CoordinateAXNode] = []
    var focusedSummary: String?
    var computerUseFocusedSummary: String?
    var selectedElementSummaries: [String] = []
    var computerUseSelectedElementSummaries: [String] = []
    var visitedFocusedElement = false
    private(set) var truncationReason: AccessibilityTreeTruncationReason?

    init(context: RenderContext) {
        self.context = context
    }

    mutating func render(
        _ root: AXUIElement,
        depth: Int = 0,
        ancestors: [AXUIElement] = [],
        parentIndex: Int? = nil,
        parentCoordinateIndex: Int? = nil
    ) {
        guard truncationReason == nil else {
            return
        }
        guard !stopIfTimedOut(depth: depth) else {
            return
        }
        guard shouldContinueRendering(nextIndex: nextIndex, visitedNodeCount: visitedNodeCount, depth: depth) else {
            appendTruncationLine(reason: .renderCap, depth: min(depth, accessibilityTreeMaxDepth - 1))
            return
        }

        guard !ancestors.contains(where: { CFEqual($0, root) }) else {
            return
        }

        if let focusedElement = context.focusedElement, CFEqual(focusedElement, root) {
            visitedFocusedElement = true
        }

        visitedNodeCount += 1
        setAXSnapshotMessagingTimeout(on: root)

        let nextAncestors = ancestors + [root]
        currentAXSnapshotReadCache()?.prefetchAttributes(of: root, attributes: rendererScalarAttributes)
        let role = stringValue(of: root, attribute: kAXRoleAttribute) ?? "AXUnknown"
        guard !stopIfTimedOut(depth: depth) else {
            return
        }
        let label = sanitizedStringValue(
            of: root,
            attribute: kAXDescriptionAttribute as String,
            characterLimit: context.textCharacterLimit
        )
        let help = sanitizedStringValue(
            of: root,
            attribute: kAXHelpAttribute as String,
            characterLimit: context.textCharacterLimit
        )
        let value = sanitizedValue(of: root, characterLimit: context.textCharacterLimit)
        let identifier = displayIdentifier(stringValue(of: root, attribute: kAXIdentifierAttribute))
        let placeholder = placeholderValue(of: root, characterLimit: context.textCharacterLimit)
        let url = urlValue(of: root, attribute: kAXURLAttribute, characterLimit: context.textCharacterLimit)
        guard !stopIfTimedOut(depth: depth) else {
            return
        }
        let isSelected = isSelectedElement(root)
        let baseTraits = summarizeTraits(of: root)
        var displayTraits = baseTraits
        if isSelected, !displayTraits.contains("selected") {
            displayTraits.insert("selected", at: 0)
        }
        let rawActions = copyActions(root) ?? []
        let exposesPrimaryClickAction = hasPrimaryClickAction(rawActions)
        let displayActions = meaningfulActions(rawActions, role: role)
        let enabled = boolValue(of: root, attribute: kAXEnabledAttribute)
        let localFrame = resolveLocalFrame(of: root, windowBounds: context.windowBounds)
        let coordinateIndex = coordinateNodes.count
        coordinateNodes.append(CoordinateAXNode(
            element: root,
            localFrame: localFrame,
            parentIndex: parentCoordinateIndex,
            enabled: enabled,
            supportsPrimaryAction: exposesPrimaryClickAction
                || (AccessibilityActions.isSelectableCollectionRole(role)
                    && boolValue(of: root, attribute: kAXSelectedAttribute) != nil)
        ))
        guard !stopIfTimedOut(depth: depth) else {
            return
        }
        let rendersCompactGenericActionTarget = shouldRenderCompactGenericActionTarget(
            role: role,
            hasPrimaryClickAction: exposesPrimaryClickAction,
            localFrame: localFrame
        )
        let rowTexts = role == kAXRowRole as String
            ? flattenedRowTexts(of: root, characterLimit: context.textCharacterLimit)
            : []
        let childTraversal = children(of: root, role: role)
        let childElements = childTraversal.elements
        let dateGridSummary = summarizedDateGrid(
            role: role,
            childElements: childElements,
            characterLimit: context.textCharacterLimit
        )
        let genericTextSummary = summarizedGenericText(
            of: root,
            role: role,
            childElements: childElements,
            characterLimit: context.textCharacterLimit,
            minimumTextCount: rendersCompactGenericActionTarget ? 1 : 2
        )
        let summaryImageChildren = genericTextSummary == nil ? [] : summaryImageDescendants(of: root)
        guard !stopIfTimedOut(depth: depth) else {
            return
        }
        let rendersSummaryAsChildren = !rendersCompactGenericActionTarget
            && shouldRenderGenericTextSummaryAsChildren(
                genericTextSummary,
                summaryImageCount: summaryImageChildren.count
            )
        let title = preferredDisplayTitle(
            for: root,
            role: role,
            label: label,
            identifier: identifier,
            explicitValue: value,
            rowTexts: rowTexts,
            characterLimit: context.textCharacterLimit
        )
        let linkText = role == "AXLink"
            ? markdownLinkText(
                for: root,
                title: title,
                label: label,
                value: value,
                characterLimit: context.textCharacterLimit
            )
            : nil
        let displayTitle = linkText ?? title
        let roleText = roleDescription(
            of: root,
            role: role,
            subrole: stringValue(of: root, attribute: kAXSubroleAttribute)
        )
        let renderedRole = rendersCompactGenericActionTarget ? kAXButtonRole as String : role
        let renderedRoleText = rendersCompactGenericActionTarget ? "button" : roleText
        let inlineRowSummary = outlineRowSummary(role: role, rows: childTraversal.rows)
        let hidesChildren = shouldSuppressChildren(
            role: role,
            title: displayTitle,
            genericTextSummary: genericTextSummary,
            dateGridSummary: dateGridSummary
        )
        let isAddressable = isAddressableForDeclaredElementIndexOperation(
            root,
            role: role,
            title: displayTitle,
            label: label,
            value: value,
            identifier: identifier,
            placeholder: placeholder,
            traits: baseTraits,
            childCount: childElements.count,
            rawActions: rawActions,
            preservesCompactGenericActionTarget: rendersCompactGenericActionTarget
        )

        let renderDecision = renderDecision(
            isAddressable: isAddressable,
            suppressChildren: hidesChildren,
            shouldElide: shouldElideNode(
                role: role,
                title: displayTitle,
                label: label,
                value: value,
                identifier: identifier,
                traits: baseTraits,
                actions: displayActions,
                childCount: childElements.count,
                genericTextSummary: genericTextSummary,
                webAreaDepth: webAreaDepth(role: role, ancestors: ancestors)
            )
        )
        guard !stopIfTimedOut(depth: depth) else {
            return
        }

        if case .elideAndPromoteChildren = renderDecision {
            for child in childElements {
                render(
                    child,
                    depth: depth,
                    ancestors: nextAncestors,
                    parentIndex: parentIndex,
                    parentCoordinateIndex: coordinateIndex
                )
            }
            return
        }

        let index: Int?
        if renderDecision.isIndexed {
            index = nextIndex
            nextIndex += 1
        } else {
            index = nil
        }

        let lineBody = formatAXTreeLineBody(
            index: index,
            role: renderedRole,
            title: displayTitle,
            value: value,
            description: label,
            help: help,
            identifier: identifier,
            placeholder: placeholder,
            url: url,
            traits: displayTraits,
            actions: displayActions,
            enabled: enabled,
            summary: inlineRowSummary ?? dateGridSummary ?? (rendersSummaryAsChildren ? nil : genericTextSummary),
            isAddressable: renderDecision.isIndexed
        )
        lines.append("\(String(repeating: "  ", count: depth))\(lineBody)")
        let computerUseLineBody = formatComputerUseTreeLineBody(
            index: index,
            role: renderedRole,
            roleText: renderedRoleText,
            title: displayTitle,
            value: value,
            description: label,
            help: help,
            identifier: identifier,
            placeholder: placeholder,
            url: url,
            traits: displayTraits,
            actions: displayActions,
            enabled: enabled,
            summary: inlineRowSummary ?? dateGridSummary ?? (rendersSummaryAsChildren ? nil : genericTextSummary)
        )
        computerUseLines.append("\(String(repeating: "\t", count: depth))\(computerUseLineBody)")

        if isSelected {
            appendSelectedElementSummary(lineBody, computerUseLineBody: computerUseLineBody)
        }

        if let index {
            records[index] = ElementRecord(
                index: index,
                identifier: identifier,
                element: root,
                localFrame: localFrame,
                role: renderedRole,
                label: structuredLabel(
                    title: displayTitle,
                    description: label,
                    value: value,
                    identifier: identifier
                ),
                value: value,
                depth: depth,
                parentIndex: parentIndex,
                enabled: enabled,
                rawActions: rawActions,
                prettyActions: prettyActionNames(rawActions),
                isValueSettable: baseTraits.contains("settable")
            )
        }

        if let focusedElement = context.focusedElement, CFEqual(focusedElement, root) {
            focusedSummary = lineBody
            computerUseFocusedSummary = computerUseLineBody
        }

        if role == kAXMenuRole as String, !isMenuOpen(root) {
            return
        }

        if role == kAXRowRole as String, boolValue(of: root, attribute: kAXSelectedAttribute) != true {
            if !childElements.isEmpty {
                coordinateNodes[coordinateIndex].childrenFullyRepresented = false
            }
            for text in rowTexts.dropFirst() {
                renderContextText(text, depth: depth + 1)
            }
            return
        }

        if rendersSummaryAsChildren, let genericTextSummary {
            coordinateNodes[coordinateIndex].childrenFullyRepresented = false
            renderContextText(genericTextSummary, depth: depth + 1)
            for image in summaryImageChildren {
                render(
                    image,
                    depth: depth + 1,
                    ancestors: nextAncestors,
                    parentIndex: index ?? parentIndex,
                    parentCoordinateIndex: coordinateIndex
                )
            }
            return
        }

        if renderDecision.suppressesChildren {
            if !childElements.isEmpty {
                coordinateNodes[coordinateIndex].childrenFullyRepresented = false
            }
            return
        }

        for child in childElements {
            render(
                child,
                depth: depth + 1,
                ancestors: nextAncestors,
                parentIndex: index ?? parentIndex,
                parentCoordinateIndex: coordinateIndex
            )
        }
    }

    private mutating func renderContextText(_ text: String, depth: Int) {
        guard truncationReason == nil, !stopIfTimedOut(depth: depth) else {
            return
        }
        guard shouldContinueRendering(nextIndex: nextIndex, visitedNodeCount: visitedNodeCount, depth: depth) else {
            appendTruncationLine(reason: .renderCap, depth: min(depth, accessibilityTreeMaxDepth - 1))
            return
        }

        let lineBody = formatAXTreeLineBody(
            index: nil,
            role: kAXStaticTextRole as String,
            title: nil,
            value: text,
            description: nil,
            help: nil,
            identifier: nil,
            placeholder: nil,
            url: nil,
            traits: [],
            actions: [],
            enabled: nil,
            isAddressable: false
        )
        lines.append("\(String(repeating: "  ", count: depth))\(lineBody)")
        let computerUseLineBody = formatComputerUseTreeLineBody(
            index: nil,
            role: kAXStaticTextRole as String,
            roleText: "text",
            title: nil,
            value: text,
            description: nil,
            help: nil,
            identifier: nil,
            placeholder: nil,
            url: nil,
            traits: [],
            actions: [],
            enabled: nil
        )
        computerUseLines.append("\(String(repeating: "\t", count: depth))\(computerUseLineBody)")
    }

    mutating func finish() {
        _ = stopIfTimedOut(depth: 0)
    }

    private mutating func stopIfTimedOut(depth: Int) -> Bool {
        guard let deadline = context.deadline,
              ContinuousClock().now >= deadline
        else {
            return false
        }

        appendTruncationLine(reason: .timeout, depth: depth)
        return true
    }

    private mutating func appendTruncationLine(
        reason: AccessibilityTreeTruncationReason,
        depth: Int
    ) {
        guard truncationReason == nil else {
            return
        }

        truncationReason = reason
        let body = truncationLineBody(reason: reason)
        lines.append("\(String(repeating: "  ", count: max(depth, 0)))\(body)")
        computerUseLines.append("\(String(repeating: "\t", count: max(depth, 0)))\(body)")
    }

    private mutating func appendSelectedElementSummary(_ lineBody: String, computerUseLineBody: String) {
        guard selectedElementSummaries.count < 8 else {
            return
        }

        if !selectedElementSummaries.contains(lineBody) {
            selectedElementSummaries.append(lineBody)
        }
        if !computerUseSelectedElementSummaries.contains(computerUseLineBody) {
            computerUseSelectedElementSummaries.append(computerUseLineBody)
        }
    }

    private func webAreaDepth(role: String, ancestors: [AXUIElement]) -> Int? {
        if role == axWebAreaRole {
            return 0
        }

        guard let webAreaIndex = ancestors.firstIndex(where: { ancestor in
            stringValue(of: ancestor, attribute: kAXRoleAttribute) == axWebAreaRole
        }) else {
            return nil
        }

        return ancestors.count - webAreaIndex
    }

    private func children(of element: AXUIElement, role: String?) -> ChildTraversalResult {
        let rows = boundedRows(of: element)
        let visibleChildren = copyArray(element, attribute: axVisibleChildrenAttribute) ?? []
        let attributes = childTraversalAttributes(
            role: role,
            hasRows: rows.totalCount > 0,
            hasVisibleChildren: !visibleChildren.isEmpty
        )
        var children: [AXUIElement] = []

        for attribute in attributes {
            let sourceValues: [AXUIElement]
            if attribute == kAXRowsAttribute as String {
                sourceValues = rows.rows
            } else if attribute == axVisibleChildrenAttribute {
                sourceValues = visibleChildren
            } else {
                sourceValues = copyArray(element, attribute: attribute) ?? []
            }

            for child in sourceValues {
                if shouldSkipChild(child, of: element) {
                    continue
                }

                if !children.contains(where: { CFEqual($0, child) }) {
                    children.append(child)
                }
            }
        }

        return ChildTraversalResult(elements: children, rows: rows)
    }

    private func isMenuOpen(_ menu: AXUIElement) -> Bool {
        guard let visibleChildren = copyArray(menu, attribute: axVisibleChildrenAttribute) else {
            return false
        }

        return !visibleChildren.isEmpty
    }
}

private enum RenderDecision {
    case indexed(suppressChildren: Bool)
    case context(suppressChildren: Bool)
    case elideAndPromoteChildren

    var isIndexed: Bool {
        if case .indexed = self {
            return true
        }

        return false
    }

    var suppressesChildren: Bool {
        switch self {
        case .indexed(let suppressChildren), .context(let suppressChildren):
            return suppressChildren
        case .elideAndPromoteChildren:
            return false
        }
    }
}

private func renderDecision(
    isAddressable: Bool,
    suppressChildren: Bool,
    shouldElide: Bool
) -> RenderDecision {
    if isAddressable {
        return .indexed(suppressChildren: suppressChildren)
    }

    if shouldElide {
        return .elideAndPromoteChildren
    }

    return .context(suppressChildren: suppressChildren)
}

private func structuredLabel(
    title: String?,
    description: String?,
    value: String?,
    identifier: String?
) -> String? {
    for candidate in [title, description, value, identifier] {
        if let candidate, !candidate.isEmpty {
            return candidate
        }
    }

    return nil
}

func formatComputerUseTreeLineBody(
    index: Int?,
    role: String,
    roleText: String,
    title: String?,
    value: String?,
    description: String?,
    help: String?,
    identifier: String?,
    placeholder: String?,
    url: String?,
    traits: [String],
    actions: [String],
    enabled: Bool?,
    summary: String? = nil
) -> String {
    let displayRole = roleText.isEmpty ? humanizeAXToken(role) : roleText
    var line = ""
    if let index {
        line = displayRole.isEmpty ? "\(index)" : "\(index) \(displayRole)"
    } else {
        line = displayRole
    }

    var displayTraits = traits
    if enabled == false, !displayTraits.contains("disabled") {
        displayTraits.insert("disabled", at: 0)
    }
    if !displayTraits.isEmpty {
        line += " (\(displayTraits.joined(separator: ", ")))"
    }

    var hasPrimaryText = false
    var hasMetadata = false

    func appendPrimary(_ text: String?) {
        guard let text, !text.isEmpty else {
            return
        }
        line += line.isEmpty ? text : " \(text)"
        hasPrimaryText = true
    }

    func appendSegment(_ label: String, _ text: String?) {
        guard let text, !text.isEmpty else {
            return
        }
        let separator = hasPrimaryText || hasMetadata ? ", " : " "
        line += "\(separator)\(label): \(text)"
        hasMetadata = true
    }

    appendPrimary(title)
    appendPrimary(summary)

    if description != title {
        appendSegment("Description", description)
    }
    if let value, !value.isEmpty, value != title {
        appendSegment("Value", value)
    }
    if help != title, help != description {
        appendSegment("Help", help)
    }
    if let placeholder, !placeholder.isEmpty, placeholder != title, placeholder != value, placeholder != description {
        appendSegment("Placeholder", placeholder)
    }
    if let url, !url.isEmpty, url != title, url != value, url != description {
        appendSegment("URL", url)
    }
    appendSegment("ID", identifier)

    if !actions.isEmpty {
        appendSegment("Secondary Actions", actions.joined(separator: ", "))
    }

    return line
}

private func shouldSkipChild(_ child: AXUIElement, of parent: AXUIElement) -> Bool {
    let parentRole = stringValue(of: parent, attribute: kAXRoleAttribute)
    guard parentRole == kAXMenuBarRole as String else {
        return false
    }

    return stringValue(of: child, attribute: kAXTitleAttribute) == "Apple"
}

private func isAddressableForDeclaredElementIndexOperation(
    _ element: AXUIElement,
    role: String,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?,
    traits: [String],
    childCount: Int,
    rawActions: [String],
    preservesCompactGenericActionTarget: Bool
) -> Bool {
    isAddressableForDeclaredElementIndexOperation(
        rawActions: rawActions,
        isValueSettable: isSettable(of: element, attribute: kAXValueAttribute as String),
        isSelectableByPrimaryClick: isSelectableByPrimaryClick(element),
        role: role,
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder,
        traits: traits,
        childCount: childCount,
        preservesCompactGenericActionTarget: preservesCompactGenericActionTarget
    )
}

func isAddressableForDeclaredElementIndexOperation(
    rawActions: [String],
    isValueSettable: Bool,
    isSelectableByPrimaryClick: Bool,
    role: String? = nil,
    title: String? = nil,
    label: String? = nil,
    value: String? = nil,
    identifier: String? = nil,
    placeholder: String? = nil,
    traits: [String] = [],
    childCount: Int = 0,
    preservesCompactGenericActionTarget: Bool = false
) -> Bool {
    if hasIndexableRawActions(
        rawActions,
        role: role,
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder,
        childCount: childCount,
        preservesCompactGenericActionTarget: preservesCompactGenericActionTarget
    ) {
        return true
    }

    if isSelectableByPrimaryClick,
       isSelectableElementAddressable(
           role: role,
           title: title,
           label: label,
           value: value,
           identifier: identifier,
           placeholder: placeholder
       )
    {
        return true
    }

    if isIdentityAddressableControl(
        role: role,
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder
    ) {
        return true
    }

    guard isValueSettable, let role else {
        return false
    }

    return isSettableValueAddressable(
        role: role,
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder,
        traits: traits
    )
}

private func isSelectableElementAddressable(
    role: String?,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?
) -> Bool {
    guard let role else {
        return true
    }

    if hasMeaningfulSelectableIdentity(
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder
    ) {
        return true
    }

    return selectableValueControlRoles.contains(role)
}

private func isIdentityAddressableControl(
    role: String?,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?
) -> Bool {
    guard let role, identityAddressableControlRoles.contains(role) else {
        return false
    }

    return hasMeaningfulSelectableIdentity(
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder
    )
}

private func hasIndexableRawActions(
    _ rawActions: [String],
    role: String?,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?,
    childCount: Int,
    preservesCompactGenericActionTarget: Bool
) -> Bool {
    let exposesPrimaryClickAction = hasPrimaryClickAction(rawActions)

    if isAnonymousRawActionLayoutWrapper(
        role: role,
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder,
        childCount: childCount
    ) {
        return preservesCompactGenericActionTarget && exposesPrimaryClickAction
    }

    if exposesPrimaryClickAction {
        return true
    }

    guard let role else {
        return false
    }

    return !meaningfulActions(rawActions, role: role).isEmpty
}

private func hasPrimaryClickAction(_ actions: [String]) -> Bool {
    let primaryActions = [
        kAXPressAction as String,
        kAXConfirmAction as String,
        "AXOpen",
    ]

    return actions.contains { action in
        primaryActions.contains { $0.caseInsensitiveCompare(action) == .orderedSame }
    }
}

private func shouldRenderCompactGenericActionTarget(
    role: String,
    hasPrimaryClickAction: Bool,
    localFrame: CGRect?
) -> Bool {
    guard hasPrimaryClickAction else {
        return false
    }

    guard role == kAXGroupRole as String || role == kAXUnknownRole as String else {
        return false
    }

    guard let localFrame,
          localFrame.width > 0,
          localFrame.height > 0,
          localFrame.width <= compactGenericActionTargetMaxWidth,
          localFrame.height <= compactGenericActionTargetMaxHeight
    else {
        return false
    }

    return true
}

private func isAnonymousRawActionLayoutWrapper(
    role: String?,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?,
    childCount: Int
) -> Bool {
    guard let role, rawActionLayoutWrapperRoles.contains(role) else {
        return false
    }

    return !hasMeaningfulSelectableIdentity(
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder
    )
}

private func isSettableValueAddressable(
    role: String,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?,
    traits: [String]
) -> Bool {
    if settableValueControlRoles.contains(role) {
        return true
    }

    if settableLayoutWrapperRoles.contains(role) {
        return false
    }

    return hasMeaningfulElementIdentity(
        title: title,
        label: label,
        value: value,
        identifier: identifier,
        placeholder: placeholder,
        traits: traits
    )
}

private let settableValueControlRoles: Set<String> = [
    kAXCheckBoxRole as String,
    kAXColorWellRole as String,
    kAXComboBoxRole as String,
    kAXDateFieldRole as String,
    kAXIncrementorRole as String,
    kAXPopUpButtonRole as String,
    kAXRadioButtonRole as String,
    kAXSliderRole as String,
    kAXTextAreaRole as String,
    kAXTextFieldRole as String,
    kAXTimeFieldRole as String,
    kAXValueIndicatorRole as String,
]

private let settableLayoutWrapperRoles: Set<String> = [
    kAXGroupRole as String,
    kAXScrollAreaRole as String,
    kAXToolbarRole as String,
    kAXUnknownRole as String,
    axWebAreaRole,
]

private let rawActionLayoutWrapperRoles: Set<String> = [
    kAXGroupRole as String,
    kAXUnknownRole as String,
]

private let selectableValueControlRoles: Set<String> = settableValueControlRoles

private let identityAddressableControlRoles: Set<String> = [
    kAXMenuButtonRole as String,
]

private func hasMeaningfulSelectableIdentity(
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?
) -> Bool {
    [title, label, value, identifier, placeholder].contains(where: { candidate in
        guard let candidate else {
            return false
        }

        return !candidate.isEmpty
    })
}

private func hasMeaningfulElementIdentity(
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    placeholder: String?,
    traits: [String]
) -> Bool {
    if [title, label, value, identifier, placeholder].contains(where: { candidate in
        guard let candidate else {
            return false
        }

        return !candidate.isEmpty
    }) {
        return true
    }

    return !traitsAreNonDescriptiveWrapperTraits(traits)
}

private func isSelectableByPrimaryClick(_ element: AXUIElement) -> Bool {
    guard !hasAncestorRole(axWebAreaRole, of: element) else {
        return false
    }

    var current = element
    var directChild = element

    for _ in 0..<8 {
        guard let parent = copyElement(current, attribute: kAXParentAttribute as String) else {
            return false
        }

        let parentRole = stringValue(of: parent, attribute: kAXRoleAttribute)
        let directChildRole = stringValue(of: directChild, attribute: kAXRoleAttribute)
        let selectedChildrenSettable = parentRole == kAXListRole as String
            ? isSettable(of: parent, attribute: kAXSelectedChildrenAttribute as String)
            : false
        let selectedRowsSettable = parentRole == kAXTableRole as String || parentRole == kAXOutlineRole as String
            ? isSettable(of: parent, attribute: kAXSelectedRowsAttribute as String)
            : false

        if selectableParentRoleSupportsPrimaryClick(
            parentRole: parentRole,
            directChildRole: directChildRole,
            selectedChildrenSettable: selectedChildrenSettable,
            selectedRowsSettable: selectedRowsSettable
        ) {
            return true
        }

        directChild = parent
        current = parent
    }

    return false
}

func selectableParentRoleSupportsPrimaryClick(
    parentRole: String?,
    directChildRole: String?,
    selectedChildrenSettable: Bool,
    selectedRowsSettable: Bool
) -> Bool {
    if parentRole == kAXListRole as String, selectedChildrenSettable {
        return true
    }

    if (parentRole == kAXTableRole as String || parentRole == kAXOutlineRole as String),
       directChildRole == kAXRowRole as String,
       selectedRowsSettable
    {
        return true
    }

    return false
}

private func hasAncestorRole(_ role: String, of element: AXUIElement) -> Bool {
    var current = element

    for _ in 0..<12 {
        guard let parent = copyElement(current, attribute: kAXParentAttribute as String) else {
            return false
        }

        if stringValue(of: parent, attribute: kAXRoleAttribute) == role {
            return true
        }

        current = parent
    }

    return false
}

private func isSelectedElement(_ element: AXUIElement) -> Bool {
    if boolValue(of: element, attribute: kAXSelectedAttribute) == true {
        return true
    }

    guard let parent = copyElement(element, attribute: kAXParentAttribute as String) else {
        return false
    }

    for attribute in [kAXSelectedChildrenAttribute as String, kAXSelectedRowsAttribute as String] {
        guard let selectedElements = copyArray(parent, attribute: attribute) else {
            continue
        }

        if selectedElements.contains(where: { CFEqual($0, element) }) {
            return true
        }
    }

    return false
}

private func summarizeTraits(of element: AXUIElement) -> [String] {
    var values: [String] = []

    if boolValue(of: element, attribute: kAXSelectedAttribute) == true {
        values.append("selected")
    }

    if boolValue(of: element, attribute: kAXExpandedAttribute) == true {
        values.append("expanded")
    }

    if boolValue(of: element, attribute: kAXEnabledAttribute) == false {
        values.append("disabled")
    }

    if isSettable(of: element, attribute: kAXValueAttribute as String) {
        values.append("settable")
    }

    if let valueType = valueTypeTrait(of: element) {
        values.append(valueType)
    }

    return values
}

private func valueTypeTrait(of element: AXUIElement) -> String? {
    guard isSettable(of: element, attribute: kAXValueAttribute as String) else {
        return nil
    }

    guard let value = attributeValue(of: element, attribute: kAXValueAttribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID() {
        return "string"
    }

    if value is NSNumber {
        if numericValueRepresentsBoolean(for: element, value: value) {
            return "boolean"
        }

        return "float"
    }

    return nil
}

private func isSettable(of element: AXUIElement, attribute: String) -> Bool {
    if let cache = currentAXSnapshotReadCache() {
        return cache.isSettable(of: element, attribute: attribute)
    }

    var settable = DarwinBoolean(false)
    let error = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
    return error == .success && settable.boolValue
}

private func sanitizedStringValue(
    of element: AXUIElement,
    attribute: String,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard let string = stringValue(of: element, attribute: attribute) else {
        return nil
    }

    let sanitized = sanitizeText(string, characterLimit: characterLimit)
    return sanitized.isEmpty ? nil : sanitized
}

private func sanitizedValue(
    of element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard stringValue(
        of: element,
        attribute: kAXSubroleAttribute
    ) != kAXSecureTextFieldSubrole as String else {
        return nil
    }

    if let string = stringValue(of: element, attribute: kAXValueAttribute) {
        let sanitized = sanitizeText(string, characterLimit: characterLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    guard let value = attributeValue(of: element, attribute: kAXValueAttribute) else {
        return nil
    }

    if let number = value as? NSNumber {
        if numericValueRepresentsBoolean(for: element, value: value) {
            return number.boolValue ? "on" : "off"
        }

        return number.stringValue
    }

    return nil
}

private func placeholderValue(
    of element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    for attribute in ["AXPlaceholderValue", "AXPlaceholder"] {
        if let string = stringValue(of: element, attribute: attribute) {
            let sanitized = sanitizeText(string, characterLimit: characterLimit)
            if !sanitized.isEmpty {
                return sanitized
            }
        }
    }

    return nil
}

private func numericValueRepresentsBoolean(for element: AXUIElement, value: CFTypeRef) -> Bool {
    guard let number = value as? NSNumber else {
        return false
    }

    guard number.doubleValue == 0 || number.doubleValue == 1 else {
        return false
    }

    let role = stringValue(of: element, attribute: kAXRoleAttribute) ?? ""
    let subrole = stringValue(of: element, attribute: kAXSubroleAttribute)

    return role == "AXTabButton"
        || subrole == "AXTabButton"
        || role == kAXCheckBoxRole as String
        || role == kAXRadioButtonRole as String
}

private func preferredDisplayTitle(
    for element: AXUIElement,
    role: String,
    label: String?,
    identifier: String?,
    explicitValue: String?,
    rowTexts: [String],
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    if let title = stringValue(of: element, attribute: kAXTitleAttribute), !title.isEmpty {
        return sanitizeText(title, characterLimit: characterLimit)
    }

    if role == kAXRowRole as String {
        return rowTexts.first
    }

    if (role == kAXOutlineRole as String || role == kAXListRole as String), let identifier {
        return identifier
    }

    if (role == kAXButtonRole as String || role == kAXPopUpButtonRole as String), let label, !label.isEmpty {
        return sanitizeText(label, characterLimit: characterLimit)
    }

    if role == kAXImageRole as String, let label, !label.isEmpty {
        return sanitizeText(label, characterLimit: characterLimit)
    }

    if (role == kAXGroupRole as String || role == kAXUnknownRole as String || role == axWebAreaRole),
       let label,
       !label.isEmpty
    {
        return sanitizeText(label, characterLimit: characterLimit)
    }

    guard roleDescription(
        of: element,
        role: role,
        subrole: stringValue(of: element, attribute: kAXSubroleAttribute)
    ) == "search text field" else {
        return nil
    }

    return explicitValue
}

private func markdownLinkText(
    for element: AXUIElement,
    title: String?,
    label: String?,
    value: String?,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard let url = urlValue(of: element, attribute: kAXURLAttribute, characterLimit: characterLimit), !url.isEmpty else {
        return nil
    }

    let text = [label, title, value]
        .compactMap { candidate -> String? in
            guard let candidate else {
                return nil
            }
            let sanitized = sanitizeText(candidate, characterLimit: characterLimit)
            return sanitized.isEmpty ? nil : sanitized
        }
        .first

    guard let text else {
        return nil
    }

    return "[\(markdownEscapedLinkText(text))](\(url))"
}

func outlineRowSummary(role: String, rows: AXRowTraversalResult) -> String? {
    guard role == kAXOutlineRole as String || role == kAXListRole as String else {
        return nil
    }

    guard !rows.rows.isEmpty, rows.rows.count < rows.totalCount else {
        return nil
    }

    return "(showing 0-\(rows.rows.count - 1) of \(rows.totalCount) items)"
}

private func urlValue(
    of element: AXUIElement,
    attribute: String,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID(), let string = value as? String {
        let sanitized = sanitizeText(string, characterLimit: characterLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    if CFGetTypeID(value) == CFURLGetTypeID(), let url = value as? URL {
        let sanitized = sanitizeText(url.absoluteString, characterLimit: characterLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    return nil
}

private func shouldSuppressChildren(
    role: String,
    title: String?,
    genericTextSummary: String?,
    dateGridSummary: String?
) -> Bool {
    if role == kAXMenuBarItemRole as String {
        return true
    }

    if role == "AXLink", title?.hasPrefix("[") == true {
        return true
    }

    if dateGridSummary != nil {
        return true
    }

    return genericTextSummary != nil
}

private func summarizedDateGrid(
    role: String,
    childElements: [AXUIElement],
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard role == "AXGrid", childElements.count >= 14 else {
        return nil
    }

    var dateValues: [String] = []
    var selectedValues: [String] = []

    for child in childElements {
        guard stringValue(of: child, attribute: kAXRoleAttribute) == kAXStaticTextRole as String else {
            return nil
        }

        guard let dateText = dateGridCellText(of: child, characterLimit: characterLimit) else {
            return nil
        }

        dateValues.append(dateText)
        if boolValue(of: child, attribute: kAXSelectedAttribute) == true {
            selectedValues.append(dateText)
        }
    }

    guard dateValues.count >= 14 else {
        return nil
    }

    let selected = selectedValues.first.map { ", selected \($0)" } ?? ""
    return "(\(dateValues.count) date cells\(selected))"
}

private func dateGridCellText(
    of element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    let candidates = [
        sanitizedValue(of: element, characterLimit: characterLimit),
        sanitizedStringValue(of: element, attribute: kAXTitleAttribute as String, characterLimit: characterLimit),
    ]

    guard let value = candidates.compactMap({ $0 }).first else {
        return nil
    }

    guard value.range(of: #"^\d{1,2}$"#, options: .regularExpression) != nil else {
        return nil
    }

    return value
}

private func summarizedGenericText(
    of element: AXUIElement,
    role: String,
    childElements: [AXUIElement],
    characterLimit: Int? = snapshotTextDefaultCharacterLimit,
    minimumTextCount: Int = 2
) -> String? {
    guard role == kAXGroupRole as String || role == kAXUnknownRole as String else {
        return nil
    }

    guard !childElements.isEmpty else {
        return nil
    }

    var texts: [String] = []
    var totalLength = 0
    guard collectSummaryTextsIfPlain(
        children: childElements,
        depth: 0,
        texts: &texts,
        totalLength: &totalLength,
        characterLimit: characterLimit
    ) else {
        return nil
    }

    guard texts.count >= minimumTextCount else {
        return nil
    }

    guard shouldMergeTextOnlySiblings(texts) else {
        return nil
    }

    let joined = sanitizeText(texts.joined(separator: " "), characterLimit: characterLimit)
        .replacingOccurrences(of: " : ", with: " :  ")
    return joined.isEmpty ? nil : joined
}

private func summaryImageDescendants(of element: AXUIElement, depth: Int = 0) -> [AXUIElement] {
    guard depth < 4 else {
        return []
    }

    let children = copyArray(element, attribute: kAXChildrenAttribute) ?? []
    var images: [AXUIElement] = []

    for child in children {
        let role = stringValue(of: child, attribute: kAXRoleAttribute) ?? ""
        if role == kAXImageRole as String {
            if !images.contains(where: { CFEqual($0, child) }) {
                images.append(child)
            }
        } else {
            for image in summaryImageDescendants(of: child, depth: depth + 1) {
                if !images.contains(where: { CFEqual($0, image) }) {
                    images.append(image)
                }
            }
        }

        if images.count >= 4 {
            return Array(images.prefix(4))
        }
    }

    return images
}

private func collectSummaryTextsIfPlain(
    children: [AXUIElement],
    depth: Int,
    texts: inout [String],
    totalLength: inout Int,
    characterLimit: Int?
) -> Bool {
    for child in children {
        let childRole = stringValue(of: child, attribute: kAXRoleAttribute) ?? ""

        if childRole == kAXStaticTextRole as String {
            if !appendSummaryText(
                summaryTextValue(of: child, characterLimit: characterLimit),
                texts: &texts,
                totalLength: &totalLength
            ) {
                return false
            }
            continue
        }

        if childRole == kAXImageRole as String {
            continue
        }

        if childRole == "AXLink",
           let linkText = summaryTextForLink(child, characterLimit: characterLimit),
           appendSummaryText(linkText, texts: &texts, totalLength: &totalLength)
        {
            continue
        }

        if childRole == kAXGroupRole as String || childRole == kAXUnknownRole as String {
            if isGenericPrimaryActionSummaryBoundary(
                role: childRole,
                actions: copyActions(child) ?? []
            ) {
                return false
            }

            guard depth < 3 else {
                return false
            }

            if collectSummaryTextsIfPlain(
                children: copyArray(child, attribute: kAXChildrenAttribute) ?? [],
                depth: depth + 1,
                texts: &texts,
                totalLength: &totalLength,
                characterLimit: characterLimit
            ) {
                continue
            }
        }

        return false
    }

    return true
}

private func isGenericPrimaryActionSummaryBoundary(role: String, actions: [String]) -> Bool {
    let genericRoles = [kAXGroupRole as String, kAXUnknownRole as String]
    return genericRoles.contains(role) && hasPrimaryClickAction(actions)
}

private func appendSummaryText(
    _ text: String?,
    texts: inout [String],
    totalLength: inout Int
) -> Bool {
    guard let text, !text.isEmpty else {
        return true
    }

    texts.append(text)
    totalLength += text.count
    return texts.count <= 8 && totalLength <= 220
}

private func summaryTextValue(
    of element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    if let value = sanitizedValue(of: element, characterLimit: characterLimit), !value.isEmpty {
        return value
    }

    guard let title = stringValue(of: element, attribute: kAXTitleAttribute) else {
        return nil
    }

    let sanitized = sanitizeText(title, characterLimit: characterLimit)
    return sanitized.isEmpty ? nil : sanitized
}

private func summaryTextForLink(
    _ element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> String? {
    guard let url = urlValue(of: element, attribute: kAXURLAttribute, characterLimit: characterLimit), !url.isEmpty else {
        return nil
    }

    var texts: [String] = []
    var totalLength = 0
    guard collectSummaryTextsIfPlain(
        children: copyArray(element, attribute: kAXChildrenAttribute) ?? [],
        depth: 0,
        texts: &texts,
        totalLength: &totalLength,
        characterLimit: characterLimit
    ) else {
        return nil
    }

    let childText = texts.joined(separator: " ")
    let sanitized = sanitizeText(childText, characterLimit: characterLimit)
    guard !sanitized.isEmpty else {
        return nil
    }

    return summaryMarkdownLinkText(text: sanitized, url: url)
}

private func summaryMarkdownLinkText(text: String, url: String) -> String {
    "[\(markdownEscapedLinkText(text))](\(url))"
}

private func roleDescription(of element: AXUIElement, role: String, subrole: String?) -> String {
    if role == kAXRowRole as String {
        return "row"
    }

    if role == kAXGroupRole as String {
        return "container"
    }

    if role == kAXMenuBarItemRole as String {
        return ""
    }

    if role == "AXLink" {
        return "link"
    }

    if role == axWebAreaRole {
        return stringValue(of: element, attribute: kAXRoleDescriptionAttribute) ?? "HTML content"
    }

    if let roleDescription = stringValue(of: element, attribute: kAXRoleDescriptionAttribute),
       !roleDescription.isEmpty
    {
        return roleDescription.lowercased()
    }

    if let subrole, subrole == kAXStandardWindowSubrole as String {
        return "standard window"
    }

    return humanizeAXToken(role)
}

private func flattenedRowTexts(
    of element: AXUIElement,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> [String] {
    let cells = copyArray(element, attribute: kAXChildrenAttribute) ?? []
    let texts = cells
        .flatMap { descendantTexts(of: $0, characterLimit: characterLimit) }
        .map { sanitizeText($0, characterLimit: characterLimit) }
        .filter { !$0.isEmpty }

    var unique: [String] = []
    var seen: Set<String> = []
    for text in texts {
        if seen.insert(text).inserted {
            unique.append(text)
        }
    }

    return unique
}

private func descendantTexts(
    of element: AXUIElement,
    depth: Int = 0,
    characterLimit: Int? = snapshotTextDefaultCharacterLimit
) -> [String] {
    guard depth < 4 else {
        return []
    }

    var values: [String] = []
    let role = stringValue(of: element, attribute: kAXRoleAttribute) ?? ""
    if role == kAXStaticTextRole as String || role == kAXTextFieldRole as String {
        if let value = sanitizedValue(of: element, characterLimit: characterLimit) {
            values.append(value)
        } else if let title = stringValue(of: element, attribute: kAXTitleAttribute) {
            values.append(sanitizeText(title, characterLimit: characterLimit))
        }
    }

    for child in copyArray(element, attribute: kAXChildrenAttribute) ?? [] {
        values.append(contentsOf: descendantTexts(of: child, depth: depth + 1, characterLimit: characterLimit))
    }

    return values
}

private let rowTraversalChunkSize = 20

private func boundedRows(of parent: AXUIElement) -> AXRowTraversalResult {
    boundedVisibleRows(
        totalCount: axAttributeValueCount(parent, attribute: kAXRowsAttribute as String),
        rowsInRange: { index, maxValues in
            axElementValues(
                parent,
                attribute: kAXRowsAttribute as String,
                index: index,
                maxValues: maxValues
            )
        },
        allRows: {
            copyArray(parent, attribute: kAXRowsAttribute as String) ?? []
        },
        parentFrame: { resolveLocalFrame(of: parent, windowBounds: nil) },
        rowFrame: { resolveLocalFrame(of: $0, windowBounds: nil) }
    )
}

func boundedVisibleRows(
    totalCount: Int?,
    rowsInRange: (_ index: Int, _ maxValues: Int) -> [AXUIElement]?,
    allRows: () -> [AXUIElement],
    parentFrame: () -> CGRect?,
    rowFrame: (AXUIElement) -> CGRect?
) -> AXRowTraversalResult {
    var cachedParentFrame: CGRect?
    var didResolveParentFrame = false
    func resolvedParentFrame() -> CGRect? {
        if !didResolveParentFrame {
            cachedParentFrame = parentFrame()
            didResolveParentFrame = true
        }
        return cachedParentFrame
    }

    func fullArrayFallback() -> AXRowTraversalResult {
        let rows = allRows()
        guard !rows.isEmpty else {
            return AXRowTraversalResult(rows: [], totalCount: 0)
        }
        return AXRowTraversalResult(
            rows: legacyVisibleRows(in: rows, parentFrame: resolvedParentFrame(), rowFrame: rowFrame),
            totalCount: rows.count
        )
    }

    guard let totalCount, totalCount >= 0 else {
        return fullArrayFallback()
    }
    guard totalCount > 0 else {
        return AXRowTraversalResult(rows: [], totalCount: 0)
    }

    func readChunk(at index: Int) -> [AXUIElement]? {
        guard let rows = rowsInRange(index, rowTraversalChunkSize),
              rows.count == min(rowTraversalChunkSize, totalCount - index)
        else {
            return nil
        }
        return rows
    }

    guard let parentFrame = resolvedParentFrame() else {
        guard let rows = readChunk(at: 0) else {
            return fullArrayFallback()
        }
        return AXRowTraversalResult(rows: rows, totalCount: totalCount)
    }

    var firstRows: [AXUIElement] = []
    var matchingRows: [AXUIElement] = []
    var index = 0
    while index < totalCount {
        guard let chunk = readChunk(at: index) else {
            return fullArrayFallback()
        }

        if firstRows.count < rowTraversalChunkSize {
            firstRows.append(contentsOf: chunk.prefix(rowTraversalChunkSize - firstRows.count))
        }

        for row in chunk {
            if let frame = rowFrame(row), frame.intersects(parentFrame) {
                matchingRows.append(row)
                if matchingRows.count == rowTraversalChunkSize {
                    return AXRowTraversalResult(rows: matchingRows, totalCount: totalCount)
                }
            }
        }
        index += chunk.count
    }

    return AXRowTraversalResult(
        rows: matchingRows.isEmpty ? firstRows : matchingRows,
        totalCount: totalCount
    )
}

private func legacyVisibleRows(
    in rows: [AXUIElement],
    parentFrame: CGRect?,
    rowFrame: (AXUIElement) -> CGRect?
) -> [AXUIElement] {
    guard let parentFrame else {
        return Array(rows.prefix(rowTraversalChunkSize))
    }

    let visible = rows.filter { row in
        guard let frame = rowFrame(row) else {
            return false
        }
        return frame.intersects(parentFrame)
    }
    return Array((visible.isEmpty ? rows : visible).prefix(rowTraversalChunkSize))
}

private func axAttributeValueCount(_ element: AXUIElement, attribute: String) -> Int? {
    var count: CFIndex = 0
    let error = AXUIElementGetAttributeValueCount(element, attribute as CFString, &count)
    guard error == .success, count >= 0 else {
        return nil
    }
    return count
}

private func axElementValues(
    _ element: AXUIElement,
    attribute: String,
    index: Int,
    maxValues: Int
) -> [AXUIElement]? {
    var values: CFArray?
    let error = AXUIElementCopyAttributeValues(
        element,
        attribute as CFString,
        index,
        maxValues,
        &values
    )
    guard error == .success, let values else {
        return nil
    }
    let elements = axElementArray(from: values)
    elements?.forEach { setAXSnapshotMessagingTimeout(on: $0) }
    return elements
}

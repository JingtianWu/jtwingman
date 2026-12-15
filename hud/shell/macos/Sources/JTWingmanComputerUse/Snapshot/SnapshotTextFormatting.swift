import ApplicationServices
import Foundation

let accessibilityTreeMaxNodeCount = 1200
let accessibilityTreeMaxDepth = 64
let accessibilityTreeTraversalTimeoutSeconds = 20
let accessibilityElementMessagingTimeoutSeconds: Float = 2
let axWebAreaRole = "AXWebArea"
let axContentsAttribute = "AXContents"
let axVisibleChildrenAttribute = "AXVisibleChildren"

func childTraversalAttributes(role: String?, hasRows: Bool, hasVisibleChildren: Bool) -> [String] {
    var attributes: [String] = []
    if !(hasRows && usesRowsAsPrimaryRole(role)) && !(hasVisibleChildren && usesVisibleChildrenAsPrimaryRole(role)) {
        attributes.append(kAXChildrenAttribute as String)
    }
    attributes.append(kAXRowsAttribute as String)
    attributes.append(axContentsAttribute)
    attributes.append(axVisibleChildrenAttribute)
    return attributes
}

private func usesRowsAsPrimaryRole(_ role: String?) -> Bool {
    [
        kAXOutlineRole as String,
        kAXListRole as String,
        kAXTableRole as String,
        "AXBrowser",
    ].contains(role)
}

private func usesVisibleChildrenAsPrimaryRole(_ role: String?) -> Bool {
    role == kAXListRole as String
}

func shouldContinueRendering(nextIndex: Int, depth: Int) -> Bool {
    nextIndex < accessibilityTreeMaxNodeCount && depth < accessibilityTreeMaxDepth
}

func shouldContinueRendering(nextIndex: Int, visitedNodeCount: Int, depth: Int) -> Bool {
    shouldContinueRendering(nextIndex: nextIndex, depth: depth)
        && visitedNodeCount < accessibilityTreeMaxNodeCount
}

enum AccessibilityTreeTruncationReason: String, Equatable, Sendable {
    case renderCap = "render_cap"
    case timeout
}

func truncationLineBody(
    reason: AccessibilityTreeTruncationReason = .renderCap
) -> String {
    switch reason {
    case .renderCap:
        "- AXTreeTruncated reason=\"render cap reached\" max_nodes=\(accessibilityTreeMaxNodeCount) max_depth=\(accessibilityTreeMaxDepth)"
    case .timeout:
        "- AXTreeTruncated reason=\"timeout\" timeout_seconds=\(accessibilityTreeTraversalTimeoutSeconds)"
    }
}

func formatAXTreeLineBody(
    index: Int?,
    role: String,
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
    summary: String? = nil,
    isAddressable: Bool? = nil
) -> String {
    let addressable = isAddressable ?? (index != nil)
    var line = "- "
    if let index {
        line += "[\(index)] "
    }
    line += role

    if let title, !title.isEmpty {
        line += " \"\(title)\""
    }
    if let value, !value.isEmpty, value != title {
        line += " = \"\(value)\""
    }
    if let description, shouldDisplayDescription(description, title: title) {
        line += " (\(description))"
    }
    if let summary, !summary.isEmpty {
        line += " \(summary)"
    }

    var metadata: [String] = []
    if addressable {
        if let help, shouldDisplayHelp(help, title: title, description: description) {
            metadata.append("help=\"\(help)\"")
        }
        if let identifier, !identifier.isEmpty {
            metadata.append("id=\(identifier)")
        }
        if let placeholder, shouldDisplayPlaceholder(placeholder, title: title, value: value, description: description) {
            metadata.append("placeholder=\"\(placeholder)\"")
        }
    }
    if let url, shouldDisplayURL(url, role: role, title: title, value: value, description: description) {
        metadata.append("url=\"\(url)\"")
    }

    let stateTraits = traits.filter { $0 != "disabled" }
    if addressable, !stateTraits.isEmpty {
        metadata.append("traits=[\(stateTraits.joined(separator: ", "))]")
    }
    if addressable, enabled == false {
        metadata.append("DISABLED")
    }
    if addressable, !actions.isEmpty {
        metadata.append("actions=[\(actions.joined(separator: ", "))]")
    }

    if !metadata.isEmpty {
        line += " \(metadata.joined(separator: " "))"
    }

    return line
}

private func shouldDisplayDescription(_ description: String, title: String?) -> Bool {
    guard !description.isEmpty, description != title else {
        return false
    }

    if let title, title.hasPrefix("[\(markdownEscapedLinkText(description))](") {
        return false
    }

    return true
}

private func shouldDisplayHelp(_ help: String, title: String?, description: String?) -> Bool {
    !help.isEmpty && help != title && help != description
}

private func shouldDisplayPlaceholder(
    _ placeholder: String,
    title: String?,
    value: String?,
    description: String?
) -> Bool {
    !placeholder.isEmpty
        && placeholder != title
        && placeholder != value
        && placeholder != description
}

private func shouldDisplayURL(
    _ url: String,
    role: String,
    title: String?,
    value: String?,
    description: String?
) -> Bool {
    guard role == axWebAreaRole else {
        return false
    }

    guard !url.isEmpty, url != title, url != value, url != description else {
        return false
    }

    if let title, title.contains("](\(url))") {
        return false
    }

    return true
}

func shouldElideNode(
    role: String,
    title: String?,
    label: String?,
    value: String?,
    identifier: String?,
    traits: [String],
    actions: [String],
    childCount: Int,
    genericTextSummary: String? = nil,
    webAreaDepth: Int? = nil
) -> Bool {
    let genericRoles = [kAXGroupRole as String, kAXUnknownRole as String, kAXScrollAreaRole as String]
    guard genericRoles.contains(role) else {
        return false
    }

    if genericTextSummary != nil {
        return false
    }

    if title == nil,
       label == nil,
       value == nil,
       identifier == nil,
       actions.isEmpty,
       traitsAreNonDescriptiveWrapperTraits(traits)
    {
        return true
    }

    return false
}

func traitsAreNonDescriptiveWrapperTraits(_ traits: [String]) -> Bool {
    traits.isEmpty || traits == ["settable", "string"]
}

func shouldRenderGenericTextSummaryAsChildren(_ genericTextSummary: String?, summaryImageCount: Int) -> Bool {
    genericTextSummary != nil && summaryImageCount > 0
}

func shouldMergeTextOnlySiblings(_ texts: [String]) -> Bool {
    if texts.contains("日期") && texts.contains("时间") {
        return false
    }

    if texts.contains(where: isSiblingCounterText(_:)) {
        return false
    }

    if texts.contains(where: isStandaloneTimeRangeText(_:)) {
        return false
    }

    let totalLength = texts.reduce(0) { $0 + $1.count }
    return texts.count <= 8 && totalLength <= 220
}

private func isSiblingCounterText(_ text: String) -> Bool {
    text.range(of: #"^\d+\s*/\s*\d+$"#, options: .regularExpression) != nil
}

private func isStandaloneTimeRangeText(_ text: String) -> Bool {
    text.range(of: #"^\d{1,2}:\d{2}\s*-\s*\d{1,2}:\d{2}$"#, options: .regularExpression) != nil
}

func meaningfulActions(_ values: [String], role: String) -> [String] {
    let cleanedValues = values.map(cleanActionName(_:))
    return cleanedValues
        .filter {
            var ignored = [
                kAXPressAction as String,
                "AXShowDefaultUI",
                "AXShowAlternateUI",
                "AXShowMenu",
                "AXConfirm",
                "AXScrollToVisible",
            ]

            if [
                kAXMenuBarRole as String,
                kAXMenuBarItemRole as String,
                kAXMenuRole as String,
                kAXMenuItemRole as String,
            ].contains(role) {
                ignored.append(contentsOf: ["AXCancel", "AXPick"])
            }

            return !ignored.contains($0)
        }
        .filter {
            guard role == kAXScrollAreaRole as String else {
                return true
            }

            if cleanedValues.contains("AXScrollUpByPage") || cleanedValues.contains("AXScrollDownByPage") {
                return $0 != "AXScrollLeftByPage" && $0 != "AXScrollRightByPage"
            }

            return true
        }
        .map(prettyActionName(_:))
}

func prettyActionNames(_ values: [String]) -> [String] {
    values.map { prettyActionName(cleanActionName($0)) }
}

func cleanActionName(_ raw: String) -> String {
    if raw.hasPrefix("AX") {
        return raw
    }

    for line in raw.split(whereSeparator: \.isNewline) {
        if let range = line.range(of: "Name:") {
            let name = line[range.upperBound...].trimmingCharacters(in: .whitespaces)
            if !name.isEmpty {
                return name
            }
        }
    }

    return raw
}

private func prettyActionName(_ value: String) -> String {
    if value == "AXZoomWindow" {
        return "zoom the window"
    }

    let stripped = value.hasPrefix("AX") ? String(value.dropFirst(2)) : value
    let withoutPage = stripped.replacingOccurrences(of: "ByPage", with: "")
    return splitCamelCase(withoutPage)
}

func humanizeAXToken(_ value: String) -> String {
    let stripped = value.hasPrefix("AX") ? String(value.dropFirst(2)) : value
    return splitCamelCase(stripped).lowercased()
}

private func splitCamelCase(_ value: String) -> String {
    var result = ""
    for character in value {
        if character.isUppercase, !result.isEmpty {
            result.append(" ")
        }
        result.append(character)
    }
    return result
}

func markdownEscapedLinkText(_ text: String) -> String {
    text
        .replacingOccurrences(of: "\\", with: "\\\\")
        .replacingOccurrences(of: "[", with: "\\[")
        .replacingOccurrences(of: "]", with: "\\]")
}

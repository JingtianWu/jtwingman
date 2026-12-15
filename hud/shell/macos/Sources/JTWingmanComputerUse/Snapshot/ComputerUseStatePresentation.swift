import Foundation

enum ComputerUseStatePresentation {
    static func renderedText(for snapshot: AppSnapshot) -> String {
        var lines: [String] = []
        lines.append("Computer Use state")
        lines.append("<app_state>")
        lines.append("App=\(appReference(for: snapshot.app))")
        lines.append("Window: \(quoted(displayWindowTitle(snapshot.windowTitle, appName: snapshot.app.name))), App: \(snapshot.app.name).")
        lines.append(contentsOf: snapshot.computerUseTreeLines ?? fallbackComputerUseTreeLines(from: snapshot.treeLines))

        let selectedSummaries = snapshot.computerUseSelectedElementSummaries.isEmpty
            ? snapshot.selectedElementSummaries.map(fallbackComputerUseLineBody(from:))
            : snapshot.computerUseSelectedElementSummaries

        if !selectedSummaries.isEmpty {
            lines.append("")
            lines.append("Selected:")
            for summary in selectedSummaries {
                lines.append("\t\(summary)")
            }
        }

        if let selectedText = snapshot.selectedText, !selectedText.isEmpty {
            lines.append("")
            lines.append("Selected text: [\(selectedText)]")
        } else {
            let focusedSummary = snapshot.computerUseFocusedSummary
                ?? snapshot.focusedSummary.map(fallbackComputerUseLineBody(from:))
            if let focusedSummary {
                lines.append("")
                lines.append("The focused UI element is \(focusedSummary)")
            }
        }

        lines.append("</app_state>")
        return lines.joined(separator: "\n")
    }

    private static func appReference(for app: RunningAppDescriptor) -> String {
        let path = app.runningApplication.bundleURL.map { url in
            let standardized = url.standardizedFileURL.path
            return standardized.hasSuffix(".app") ? "\(standardized)/" : standardized
        }
        let identifier = app.bundleIdentifier

        if let path, let identifier {
            return "\(path) (bundleID \(identifier), pid \(app.pid))"
        }
        if let path {
            return "\(path) (pid \(app.pid))"
        }
        if let identifier {
            return "\(identifier) (pid \(app.pid))"
        }
        return "\(app.name) (pid \(app.pid))"
    }

    private static func fallbackComputerUseTreeLines(from treeLines: [String]) -> [String] {
        treeLines.map { line in
            let spaceCount = line.prefix(while: { $0 == " " }).count
            let depth = spaceCount / 2
            let body = line.dropFirst(spaceCount)
            return "\(String(repeating: "\t", count: depth))\(fallbackComputerUseLineBody(from: String(body)))"
        }
    }

    private static func fallbackComputerUseLineBody(from line: String) -> String {
        var body = line.trimmingCharacters(in: .whitespaces)
        if body.hasPrefix("- ") {
            body.removeFirst(2)
        }

        let parsed = parseIndexRoleAndTail(from: body)
        var result = ""
        if let index = parsed.index {
            result = parsed.role.isEmpty ? index : "\(index) \(presentedRole(parsed.role))"
        } else {
            result = presentedRole(parsed.role)
        }

        let tail = presentedTail(parsed.tail)
        if !tail.isEmpty {
            result += result.isEmpty ? tail : " \(tail)"
        }
        return result
    }

    private static func parseIndexRoleAndTail(from body: String) -> (index: String?, role: String, tail: String) {
        var remainder = body.trimmingCharacters(in: .whitespaces)
        var index: String?

        if remainder.hasPrefix("["),
           let close = remainder.firstIndex(of: "]")
        {
            index = String(remainder[remainder.index(after: remainder.startIndex)..<close])
            remainder = String(remainder[remainder.index(after: close)...]).trimmingCharacters(in: .whitespaces)
        }

        guard let roleEnd = remainder.firstIndex(where: { $0 == " " || $0 == "\t" }) else {
            return (index, remainder, "")
        }

        let role = String(remainder[..<roleEnd])
        let tail = String(remainder[roleEnd...]).trimmingCharacters(in: .whitespaces)
        return (index, role, tail)
    }

    private static func presentedRole(_ role: String) -> String {
        switch role {
        case "AXGroup":
            return "container"
        case "AXStaticText":
            return "text"
        case "AXTextArea":
            return "text entry area"
        case "AXWebArea":
            return "HTML content"
        case "AXUnknown":
            return "unknown"
        default:
            return humanizeAXToken(role)
        }
    }

    private static func presentedTail(_ tail: String) -> String {
        tail
            .replacingOccurrences(of: "\"", with: "")
            .replacingOccurrences(of: " = ", with: " Value: ")
            .replacingOccurrences(of: " actions=[", with: ", Secondary Actions: ")
            .replacingOccurrences(of: " traits=[", with: " (")
            .replacingOccurrences(of: " help=", with: " Help: ")
            .replacingOccurrences(of: " id=", with: " ID: ")
            .replacingOccurrences(of: " placeholder=", with: " Placeholder: ")
            .replacingOccurrences(of: " url=", with: " URL: ")
            .replacingOccurrences(of: "]", with: "")
    }
}

import Foundation

enum TerminalBundleDetection {
    static let terminalBundleIDs = [
        "co.zeit.hyper",
        "com.apple.Terminal",
        "com.github.wez.wezterm",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
        "dev.warp.Warp-Stable",
        "dev.zed.Zed.Helper",
        "io.alacritty",
        "net.kovidgoyal.kitty",
        "org.alacritty",
    ]

    static func isTerminalBundleID(_ bundleID: String?) -> Bool {
        guard let bundleID else {
            return false
        }
        return terminalBundleIDs.contains(bundleID)
    }
}

enum ScreenSharingBundleDetection {
    static let bundleIdentifier = "com.apple.ScreenSharing"

    static func isScreenSharingBundleID(_ bundleID: String?) -> Bool {
        bundleID == bundleIdentifier
    }
}

enum ScreenSharingTypeTextDeliveryPolicy: Equatable {
    case ordinary
    case refuseBackground
    case physicalForeground
}

func screenSharingTypeTextDeliveryPolicy(
    bundleIdentifier: String?,
    deliveryMode: TextDeliveryMode
) -> ScreenSharingTypeTextDeliveryPolicy {
    guard ScreenSharingBundleDetection.isScreenSharingBundleID(
        bundleIdentifier
    ) else {
        return .ordinary
    }
    return deliveryMode == .foreground
        ? .physicalForeground
        : .refuseBackground
}

enum TextPayloadSanitizer {
    private static let protocolTagNames = [
        "text",
        "parameter",
        "invoke",
        "function_calls",
        "function_call",
        "tool_use",
        "tool_call",
        "antml:parameter",
        "antml:invoke",
        "antml:function_calls",
    ]

    static func stripTrailingAgentProtocolTags(_ text: String) -> String {
        let trimmedEnd = endIndexAfterTrimmingTrailingWhitespace(in: text[...])
        guard trimmedEnd > text.startIndex else {
            return text
        }

        var cursor = trimmedEnd
        var strippedAny = false

        while true {
            cursor = endIndexAfterTrimmingTrailingWhitespace(in: text[..<cursor])
            guard cursor > text.startIndex else {
                break
            }

            guard text[text.index(before: cursor)] == ">" else {
                break
            }

            guard let openRange = text[..<cursor].range(of: "</", options: .backwards) else {
                break
            }

            let innerEnd = text.index(before: cursor)
            let inner = String(text[openRange.upperBound..<innerEnd])
            guard !inner.isEmpty, !inner.contains(where: \.isWhitespace) else {
                break
            }

            guard protocolTagNames.contains(where: { inner.caseInsensitiveCompare($0) == .orderedSame }) else {
                break
            }

            if hasMatchingOpener(in: text[..<openRange.lowerBound], name: inner) {
                break
            }

            strippedAny = true
            cursor = openRange.lowerBound
        }

        guard strippedAny else {
            return text
        }

        let keptEnd = endIndexAfterTrimmingTrailingWhitespace(in: text[..<cursor])
        return String(text[..<keptEnd])
    }

    private static func hasMatchingOpener<S: StringProtocol>(in prelude: S, name: String) -> Bool {
        let lowerPrelude = prelude.lowercased()
        let needle = "<\(name.lowercased())"
        var searchStart = lowerPrelude.startIndex

        while searchStart < lowerPrelude.endIndex,
              let range = lowerPrelude[searchStart...].range(of: needle) {
            let after = range.upperBound
            if after == lowerPrelude.endIndex {
                return true
            }

            let next = lowerPrelude[after]
            if next == ">" || next.isWhitespace {
                return true
            }

            searchStart = after
        }

        return false
    }

    private static func endIndexAfterTrimmingTrailingWhitespace<S: StringProtocol>(in value: S) -> S.Index {
        var end = value.endIndex
        while end > value.startIndex {
            let previous = value.index(before: end)
            guard value[previous].isWhitespace else {
                break
            }
            end = previous
        }
        return end
    }
}

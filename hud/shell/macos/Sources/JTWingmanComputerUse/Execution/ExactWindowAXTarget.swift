import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

struct ExactWindowAXTargetFacts: Equatable, Sendable {
    let isPresent: Bool
    let isMinimized: Bool?
    let isApplicationHidden: Bool?
}

struct TypeTextWindowFacts: Equatable, Sendable {
    let targetIsSemanticReady: Bool
    let targetIsReady: Bool
    let targetIsFrontmost: Bool
    let targetIsFocusedWindow: Bool
    let competingKeyboardDestinations: Int
    let exactWindowRoutingAvailable: Bool
}

enum TypeTextKeyboardRoute: Equatable, Sendable {
    case process
    case exactWindow
    case refused(String)
}

enum TypeTextApplicationKeyboardPolicy: Equatable, Sendable {
    case standard
    case foregroundRequiredWhenBackgrounded
}

func typeTextApplicationKeyboardPolicy(
    bundleIdentifier: String?,
    bundleURL: URL? = nil,
    text: String = ""
) -> TypeTextApplicationKeyboardPolicy {
    switch bundleIdentifier {
    case "com.apple.MobileSMS":
        // Messages SceneWindow text fields drop window-routed Unicode events
        // while backgrounded. Use PID events only when the exact window is
        // already frontmost or a verified foreground session has made it so.
        return .foregroundRequiredWhenBackgrounded
    default:
        break
    }

    if text.unicodeScalars.contains(where: { $0.value > 0x7F }),
       typeTextIsChromiumFamilyApplication(
           bundleIdentifier: bundleIdentifier,
           bundleURL: bundleURL
       )
    {
        // Chromium and Electron accept routed ASCII key events but discard
        // routed Unicode payloads. A verified foreground PID route preserves
        // those graphemes without risking a silent partial insertion.
        return .foregroundRequiredWhenBackgrounded
    }
    return .standard
}

private func typeTextIsChromiumFamilyApplication(
    bundleIdentifier: String?,
    bundleURL: URL?
) -> Bool {
    let identifier = bundleIdentifier?.lowercased() ?? ""
    if identifier == "com.google.chrome"
        || identifier.hasPrefix("com.google.chrome.")
        || identifier == "org.chromium.chromium"
        || identifier == "com.spotify.client"
        || identifier == "com.microsoft.edgemac"
        || identifier.hasPrefix("com.microsoft.edgemac.")
        || identifier == "com.brave.browser"
        || identifier == "company.thebrowser.browser"
    {
        return true
    }

    guard let frameworksURL = bundleURL?
        .appendingPathComponent("Contents/Frameworks", isDirectory: true),
          let frameworkNames = try? FileManager.default
            .contentsOfDirectory(atPath: frameworksURL.path)
    else {
        return false
    }
    return frameworkNames.contains { name in
        let normalized = name.lowercased()
        return normalized == "electron framework.framework"
            || normalized == "chromium embedded framework.framework"
            || normalized == "google chrome framework.framework"
    }
}

func typeTextKeyboardRouteStillValid(
    _ route: TypeTextKeyboardRoute,
    facts: TypeTextWindowFacts,
    deliveryMode: TextDeliveryMode,
    applicationPolicy: TypeTextApplicationKeyboardPolicy
) -> Bool {
    guard facts.targetIsReady else {
        return false
    }
    if deliveryMode == .foreground {
        guard facts.targetIsFrontmost, facts.targetIsFocusedWindow else {
            return false
        }
        switch route {
        case .process:
            return true
        case .exactWindow:
            return facts.exactWindowRoutingAvailable
        case .refused:
            return false
        }
    }
    return typeTextKeyboardRoute(
        facts: facts,
        deliveryMode: deliveryMode,
        applicationPolicy: applicationPolicy
    ) == route
}

func typeTextKeyboardRoute(
    facts: TypeTextWindowFacts,
    deliveryMode: TextDeliveryMode,
    applicationPolicy: TypeTextApplicationKeyboardPolicy = .standard
) -> TypeTextKeyboardRoute {
    guard facts.targetIsReady else {
        return .refused(
            "The exact target window is stale, hidden, minimized, or has unreadable visibility state."
        )
    }
    if deliveryMode == .foreground {
        return .process
    }
    if facts.targetIsFrontmost, facts.targetIsFocusedWindow {
        return .process
    }
    if applicationPolicy == .foregroundRequiredWhenBackgrounded {
        return .refused(
            "This app does not reliably accept background keyboard text. Retry with delivery_mode set to foreground."
        )
    }
    if facts.exactWindowRoutingAvailable {
        return .exactWindow
    }
    if facts.competingKeyboardDestinations == 0 {
        return .process
    }
    return .refused(
        "Background text delivery is ambiguous because the app has another eligible keyboard window and exact-window routing is unavailable."
    )
}

func exactWindowAXTargetIsReady(
    _ facts: ExactWindowAXTargetFacts
) -> Bool {
    facts.isPresent
        && facts.isMinimized == false
        && facts.isApplicationHidden == false
}

enum ExactWindowAXTarget {
    static let maximumAncestryDepth = 40

    static func validateKeyboardTarget(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) throws {
        let facts = facts(
            processIdentifier: processIdentifier,
            windowID: windowID
        )
        guard exactWindowAXTargetIsReady(facts) else {
            throw ComputerUseError.stateUnavailable(
                "The exact-window target is absent from the process's current accessibility windows, minimized, hidden, or has unreadable visibility state."
            )
        }
    }

    static func typeTextWindowFacts(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) -> TypeTextWindowFacts {
        let application = AXUIElementCreateApplication(processIdentifier)
        AccessibilityEnablement.shared.assert(
            pid: processIdentifier,
            root: application
        )
        let windows = copyArray(
            application,
            attribute: kAXWindowsAttribute as String
        ) ?? []
        let appHidden = boolValue(
            of: application,
            attribute: "AXHidden"
        )
        let windowServerRecords = SnapshotWindowRecord.allWindows().filter {
            $0.pid == processIdentifier && $0.layer == 0 && $0.isOnScreen
        }
        let windowServerIDs = Set(windowServerRecords.map(\.windowID))
        let records: [(windowID: CGWindowID, minimized: Bool?)] = windows
            .compactMap { window in
                guard let mapped = AccessibilitySnapshotBuilder.windowID(
                    of: window
                ) else {
                    return nil
                }
                return (
                    mapped,
                    boolValue(
                        of: window,
                        attribute: kAXMinimizedAttribute as String
                    )
                )
            }
        let target = records.first { $0.windowID == windowID }
        let targetReady = windowServerIDs.contains(windowID)
            && target != nil
            && target?.minimized == false
            && appHidden == false
        let competing = records.filter { record in
            record.windowID != windowID
                && record.minimized != true
                && windowServerIDs.contains(record.windowID)
        }.count
        let focusedWindowID = SystemComputerUseWindowInspector()
            .focusedWindow(processIdentifier: processIdentifier)?
            .windowID

        return TypeTextWindowFacts(
            targetIsSemanticReady: target != nil,
            targetIsReady: targetReady,
            targetIsFrontmost: SkyLightEventPoster
                .actualFrontmostProcessIdentifier() == processIdentifier,
            targetIsFocusedWindow: focusedWindowID == windowID,
            competingKeyboardDestinations: competing,
            exactWindowRoutingAvailable: SkyLightEventPoster
                .routedKeyboardCapability.isAvailable
        )
    }

    static func focusedElement(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) -> AXUIElement? {
        let application = AXUIElementCreateApplication(processIdentifier)
        guard let element = copyElement(
            application,
            attribute: kAXFocusedUIElementAttribute as String
        ),
              Self.windowID(of: element) == windowID
        else {
            return nil
        }
        return element
    }

    static func windowID(of element: AXUIElement) -> CGWindowID? {
        if let window = copyElement(element, attribute: "AXWindow"),
           let windowID = AccessibilitySnapshotBuilder.windowID(of: window)
        {
            return windowID
        }

        var current = element
        for _ in 0..<maximumAncestryDepth {
            let role = stringValue(
                of: current,
                attribute: kAXRoleAttribute as String
            )
            if role == kAXWindowRole as String || role == "AXSheet" {
                return AccessibilitySnapshotBuilder.windowID(of: current)
            }
            if role == kAXApplicationRole as String || role == nil {
                return nil
            }

            guard let parent = copyElement(
                current,
                attribute: kAXParentAttribute as String
            ) else {
                return nil
            }
            current = parent
        }
        return nil
    }

    private static func facts(
        processIdentifier: pid_t,
        windowID: CGWindowID
    ) -> ExactWindowAXTargetFacts {
        let application = AXUIElementCreateApplication(processIdentifier)
        AccessibilityEnablement.shared.assert(
            pid: processIdentifier,
            root: application
        )
        let windows = copyArray(
            application,
            attribute: kAXWindowsAttribute as String
        ) ?? []
        let target = windows.first {
            AccessibilitySnapshotBuilder.windowID(of: $0) == windowID
        }
        return ExactWindowAXTargetFacts(
            isPresent: target != nil,
            isMinimized: target.flatMap {
                boolValue(
                    of: $0,
                    attribute: kAXMinimizedAttribute as String
                )
            },
            isApplicationHidden: boolValue(
                of: application,
                attribute: "AXHidden"
            )
        )
    }
}

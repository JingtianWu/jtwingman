import ApplicationServices
import Foundation

enum AccessibilityPrimaryActionResult {
    case performed
    case verifiedSelection(role: String, routed: Bool)
    case unavailable
    case advertisedPressFailed

    var performedAction: Bool {
        switch self {
        case .performed, .verifiedSelection:
            true
        case .unavailable, .advertisedPressFailed:
            false
        }
    }
}

final class CollectionSelectionReadback {
    let role: String
    private let target: AXUIElement

    init(role: String, target: AXUIElement) {
        self.role = role
        self.target = target
    }

    func observe() -> Bool? {
        boolValue(of: target, attribute: kAXSelectedAttribute)
    }
}

enum AccessibilityActions {
    static let nonSettableSetValueErrorMessage = "Cannot set a value for an element that is not settable"
    static let maximumSelectionAncestors = 8

    static func ensureActionEnabled(_ action: String, on element: AXUIElement) throws {
        var value: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(
            element,
            kAXEnabledAttribute as CFString,
            &value
        )
        guard result == .success, let value else {
            return
        }

        let enabled: Bool?
        if CFGetTypeID(value) == CFBooleanGetTypeID() {
            enabled = CFBooleanGetValue((value as! CFBoolean))
        } else {
            enabled = (value as? NSNumber)?.boolValue
        }

        if enabled == false {
            throw ComputerUseError.stateUnavailable(
                "refusing \(action): the target reports AXEnabled=false"
            )
        }
    }

    static func performPrimaryAction(
        on element: AXUIElement,
        repeatCount: Int = 1,
        routedSelection: ((CollectionSelectionReadback) throws -> Void)? = nil
    ) throws -> AccessibilityPrimaryActionResult {
        let availableActions = copyActions(element) ?? []
        let press = kAXPressAction as String
        let advertisesPress = availableActions.contains(press)

        if advertisesPress {
            if try performAction(
                named: press,
                on: element,
                availableActions: availableActions,
                repeatCount: repeatCount
            ) {
                return .performed
            }
            if repeatCount <= 1, let role = selectNearestContainer(element) {
                return .verifiedSelection(role: role, routed: false)
            }
            return .advertisedPressFailed
        }

        if repeatCount <= 1 {
            if let role = selectNearestContainer(element) {
                return .verifiedSelection(role: role, routed: false)
            }
            if let routedSelection,
               let selection = captureNearestContainerSelection(element)
            {
                try routedSelection(selection)
                return .verifiedSelection(role: selection.role, routed: true)
            }
        }

        if try performAction(
            named: kAXConfirmAction as String,
            on: element,
            availableActions: availableActions,
            repeatCount: repeatCount
        ) {
            return .performed
        }

        if try performAction(
            named: "AXOpen",
            on: element,
            availableActions: availableActions,
            repeatCount: repeatCount
        ) {
            return .performed
        }
        return .unavailable
    }

    static func performShowMenu(on element: AXUIElement, repeatCount: Int = 1) throws -> Bool {
        try performAction(
            named: kAXShowMenuAction as String,
            on: element,
            availableActions: copyActions(element) ?? [],
            repeatCount: repeatCount
        )
    }

    static func performActionRegardlessOfAdvertisement(
        _ action: String,
        on element: AXUIElement
    ) throws {
        try ensureActionEnabled(action, on: element)
        let result = AXUIElementPerformAction(element, action as CFString)
        guard result == .success else {
            throw ComputerUseError.stateUnavailable(
                "AXUIElementPerformAction(\(action)) failed with \(result.rawValue)"
            )
        }
    }

    static func setAXValue(_ value: CFTypeRef, on element: AXUIElement) throws -> Bool {
        guard try isSettableForSetValue(element: element, attribute: kAXValueAttribute as String) else {
            throw ComputerUseError.stateUnavailable(nonSettableSetValueErrorMessage)
        }

        let result = AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, value)
        guard result == .success else {
            throw ComputerUseError.stateUnavailable("AXUIElementSetAttributeValue(\(kAXValueAttribute)) failed with \(result.rawValue)")
        }

        return true
    }

    static func performAction(
        named action: String,
        on element: AXUIElement,
        availableActions: [String],
        repeatCount: Int = 1
    ) throws -> Bool {
        guard let advertisedAction = availableActions.first(where: { $0.caseInsensitiveCompare(action) == .orderedSame }) else {
            return false
        }

        let attempts = max(repeatCount, 1)
        for index in 0..<attempts {
            try ensureActionEnabled(advertisedAction, on: element)
            let result = AXUIElementPerformAction(element, advertisedAction as CFString)
            switch result {
            case .success:
                if index < attempts - 1 {
                    Thread.sleep(forTimeInterval: 0.05)
                }
            case .attributeUnsupported where action.caseInsensitiveCompare("AXOpen") == .orderedSame:
                return true
            case _ where isNormalUnsupportedAXError(result):
                return false
            default:
                throw ComputerUseError.stateUnavailable("AXUIElementPerformAction(\(action)) failed with \(result.rawValue)")
            }
        }

        return true
    }

    private static func isSettableForSetValue(element: AXUIElement, attribute: String) throws -> Bool {
        var settable = DarwinBoolean(false)
        let result = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
        return try valueAttributeIsSettable(result: result, settable: settable.boolValue, attribute: attribute)
    }

    static func valueAttributeIsSettable(result: AXError, settable: Bool, attribute: String) throws -> Bool {
        guard result == .success else {
            throw ComputerUseError.stateUnavailable("AXUIElementIsAttributeSettable(\(attribute)) failed with \(result.rawValue)")
        }

        return settable
    }

    static func isSelectableCollectionRole(_ role: String) -> Bool {
        switch role {
        case "AXRow", "AXCell", "AXListItem", "AXImage":
            true
        default:
            false
        }
    }

    static func selectionWriteIsVerified(result: AXError, readback: Bool?) -> Bool {
        result == .success && readback == true
    }

    static func selectNearestContainer(_ element: AXUIElement) -> String? {
        var current = element

        for _ in 0..<maximumSelectionAncestors {
            let role = stringValue(of: current, attribute: kAXRoleAttribute) ?? ""
            if isSelectableCollectionRole(role),
               boolValue(of: current, attribute: kAXSelectedAttribute) != nil
            {
                let result = AXUIElementSetAttributeValue(
                    current,
                    kAXSelectedAttribute as CFString,
                    kCFBooleanTrue
                )
                if result == .success,
                   selectionWriteIsVerified(
                       result: result,
                       readback: boolValue(of: current, attribute: kAXSelectedAttribute)
                   )
                {
                    return role
                }
            }

            guard let parent = copyElement(current, attribute: kAXParentAttribute as String) else {
                return nil
            }
            current = parent
        }

        return nil
    }

    static func captureNearestContainerSelection(
        _ element: AXUIElement
    ) -> CollectionSelectionReadback? {
        var current = element

        for _ in 0..<maximumSelectionAncestors {
            let role = stringValue(of: current, attribute: kAXRoleAttribute) ?? ""
            if isSelectableCollectionRole(role),
               boolValue(of: current, attribute: kAXSelectedAttribute) != nil
            {
                return CollectionSelectionReadback(
                    role: role,
                    target: current
                )
            }

            guard let parent = copyElement(current, attribute: kAXParentAttribute as String) else {
                return nil
            }
            current = parent
        }

        return nil
    }

    private static func isNormalUnsupportedAXError(_ result: AXError) -> Bool {
        switch result {
        case .failure,
             .illegalArgument,
             .invalidUIElement,
             .cannotComplete,
             .attributeUnsupported,
             .actionUnsupported,
             .notImplemented,
             .noValue:
            return true
        default:
            return false
        }
    }
}

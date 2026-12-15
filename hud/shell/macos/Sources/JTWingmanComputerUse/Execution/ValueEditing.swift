import ApplicationServices
import Darwin
import Foundation

enum TextDeliveryPath: Equatable {
    case selectedText
    case keyboard(verified: Bool)
}

struct SetValueOutcome {
    let detail: String
    var verified: Bool?
    var changed: Bool?
}

enum TypedProgress: Equatable {
    case complete
    case partial(Int)
    case unchanged
    case unverifiable
}

enum SetValueDeliveryPolicy: Equatable {
    case standard
    case exactSemanticOnly

    var allowsNonSemanticFallbacks: Bool {
        self == .standard
    }
}

enum ValueEditing {
    static func setFocusedValueOutcome(
        _ value: String,
        in snapshot: AppSnapshot
    ) throws -> SetValueOutcome {
        guard let focusedElement = snapshot.focusedElement else {
            throw ComputerUseError.stateUnavailable(
                "The target app does not expose a focused accessibility element."
            )
        }

        let cachedRecord = snapshot.elements.values.first { record in
            guard let element = record.element else {
                return false
            }
            return CFEqual(element, focusedElement)
        }
        return try setFocusedValueOutcome(
            value,
            element: focusedElement,
            cachedRecord: cachedRecord,
            currentValue: focusedValue(in: snapshot),
            targetApp: snapshot.app
        )
    }

    static func setFocusedValueOutcome(
        _ value: String,
        targetApp: RunningAppDescriptor
    ) throws -> SetValueOutcome {
        guard let focusedElement = focusedAXElement(pid: targetApp.pid) else {
            throw ComputerUseError.stateUnavailable(
                "The target app does not expose a focused accessibility element."
            )
        }
        return try setFocusedValueOutcome(
            value,
            element: focusedElement,
            cachedRecord: nil,
            currentValue: liveAXStringValuePreservingEmpty(
                of: focusedElement,
                attribute: kAXValueAttribute as String
            ),
            targetApp: targetApp
        )
    }

    static func setFocusedValueOutcome(
        _ value: String,
        exactFocusedElement: AXUIElement,
        targetApp: RunningAppDescriptor
    ) throws -> SetValueOutcome {
        try setFocusedValueOutcome(
            value,
            element: exactFocusedElement,
            cachedRecord: nil,
            currentValue: liveAXStringValuePreservingEmpty(
                of: exactFocusedElement,
                attribute: kAXValueAttribute as String
            ),
            targetApp: targetApp,
            deliveryPolicy: .exactSemanticOnly
        )
    }

    private static func setFocusedValueOutcome(
        _ value: String,
        element: AXUIElement,
        cachedRecord: ElementRecord?,
        currentValue: String?,
        targetApp: RunningAppDescriptor,
        deliveryPolicy: SetValueDeliveryPolicy = .standard
    ) throws -> SetValueOutcome {
        let record = cachedRecord ?? ElementRecord(
            index: -1,
            identifier: nil,
            element: element,
            localFrame: nil,
            role: stringValue(
                of: element,
                attribute: kAXRoleAttribute as String
            ),
            label: stringValue(
                of: element,
                attribute: kAXTitleAttribute as String
            ),
            value: currentValue,
            depth: nil,
            parentIndex: nil,
            enabled: nil,
            rawActions: [],
            prettyActions: [],
            isValueSettable: true
        )
        return try setValueOutcome(
            record: record,
            value: value,
            targetApp: targetApp,
            deliveryPolicy: deliveryPolicy
        )
    }

    static func focusedValue(in snapshot: AppSnapshot) -> String? {
        guard let element = snapshot.focusedElement else {
            return nil
        }
        return liveAXStringValuePreservingEmpty(
            of: element,
            attribute: kAXValueAttribute as String
        )
    }

    @discardableResult
    static func setValue(
        record: ElementRecord,
        value: String,
        targetApp: RunningAppDescriptor? = nil
    ) throws -> Bool {
        _ = try setValueOutcome(record: record, value: value, targetApp: targetApp)
        return true
    }

    static func setValueOutcome(
        record: ElementRecord,
        value: String,
        targetApp: RunningAppDescriptor? = nil
    ) throws -> SetValueOutcome {
        try setValueOutcome(
            record: record,
            value: value,
            targetApp: targetApp,
            deliveryPolicy: .standard
        )
    }

    private static func setValueOutcome(
        record: ElementRecord,
        value: String,
        targetApp: RunningAppDescriptor?,
        deliveryPolicy: SetValueDeliveryPolicy
    ) throws -> SetValueOutcome {
        guard let element = record.element else {
            throw ComputerUseError.stateUnavailable("element \(record.index) has no backing accessibility object")
        }

        let role = stringValue(of: element, attribute: kAXRoleAttribute as String) ?? ""
        let targetIsWebContent = targetInWebArea(element)
        if deliveryPolicy.allowsNonSemanticFallbacks,
           role == kAXPopUpButtonRole as String
        {
            let detail = try selectPopupOption(
                element: element,
                record: record,
                value: value,
                targetApp: targetApp
            )
            return SetValueOutcome(detail: detail, verified: nil, changed: nil)
        }

        guard try isSettableForSetValue(element: element, attribute: kAXValueAttribute as String) else {
            throw ComputerUseError.stateUnavailable(AccessibilityActions.nonSettableSetValueErrorMessage)
        }

        let numericTarget = finiteNumber(from: value)
        let before = liveAXValueStringForVerification(of: element, attribute: kAXValueAttribute as String)
        let directError: AXError
        if let numericTarget {
            let numberError = setAXValue(NSNumber(value: numericTarget), on: element)
            if numberError == .success {
                directError = numberError
            } else {
                directError = setAXValue(value as CFString, on: element)
            }
        } else {
            directError = setAXValue(
                axValueForStringInput(
                    value,
                    existingValue: attributeValue(of: element, attribute: kAXValueAttribute as String)
                ),
                on: element
            )
        }

        let outcome: SetValueOutcome
        if directError == .success {
            let after = liveAXValueStringForVerification(of: element, attribute: kAXValueAttribute as String)
            let classification = classifyWrite(
                before: before,
                after: after,
                requested: value,
                numeric: numericTarget != nil
            )
            let suffix: String
            switch (classification.verified, classification.changed) {
            case (true?, false?):
                suffix = " Value already matched; write was idempotent."
            case (true?, _):
                suffix = ""
            case (false?, _):
                suffix = " Read-back did not confirm the value; verify via screenshot."
            case (nil, _):
                suffix = " Value is not readable through AX; could not confirm."
            }
            outcome = SetValueOutcome(
                detail: "✅ Set AXValue on [\(record.index)] \(role).\(suffix)",
                verified: classification.verified,
                changed: classification.changed
            )
        } else if let numericTarget, stepToValue(element, target: numericTarget) {
            let after = liveAXValueStringForVerification(of: element, attribute: kAXValueAttribute as String)
            let classification = classifyWrite(
                before: before,
                after: after,
                requested: value,
                numeric: true
            )
            outcome = SetValueOutcome(
                detail: "✅ Set AXValue on [\(record.index)] \(role) via AXIncrement/AXDecrement stepping.",
                verified: classification.verified,
                changed: classification.changed
            )
        } else {
            throw ComputerUseError.stateUnavailable(
                "AXUIElementSetAttributeValue(\(kAXValueAttribute)) failed with \(directError.rawValue)"
            )
        }

        return finalizedSetValueOutcome(outcome, targetIsWebContent: targetIsWebContent)
    }

    private static func focusedAXElement(pid: pid_t) -> AXUIElement? {
        let appElement = AXUIElementCreateApplication(pid)
        return liveAXElement(of: appElement, attribute: kAXFocusedUIElementAttribute as String)
    }

    private static func selectPopupOption(
        element: AXUIElement,
        record: ElementRecord,
        value: String,
        targetApp: RunningAppDescriptor?
    ) throws -> String {
        let children = copyArray(element, attribute: kAXChildrenAttribute as String) ?? []
        let elementTitle = stringValue(of: element, attribute: kAXTitleAttribute as String)
            ?? record.label
            ?? ""

        if !children.isEmpty {
            let valueLower = value.lowercased()
            var available: [String] = []

            for child in children {
                let childTitle = stringValue(of: child, attribute: kAXTitleAttribute as String) ?? ""
                let childValue = stringValue(of: child, attribute: kAXValueAttribute as String) ?? ""
                available.append(childTitle.isEmpty ? childValue : childTitle)

                guard childTitle.lowercased() == valueLower || childValue.lowercased() == valueLower else {
                    continue
                }

                let result = AXUIElementPerformAction(child, kAXPressAction as CFString)
                guard result == .success else {
                    throw ComputerUseError.stateUnavailable(
                        "AXPress on child option failed with \(result.rawValue)"
                    )
                }
                let optionTitle = childTitle.isEmpty ? value : childTitle
                return "✅ Selected '\(optionTitle)' in AXPopUpButton [\(record.index)] \"\(elementTitle)\" via AX child AXPress."
            }

            let availableText = available
                .map { "\"\($0)\"" }
                .joined(separator: ", ")
            throw ComputerUseError.stateUnavailable(
                "No AX child matching '\(value)' in AXPopUpButton [\(record.index)] \"\(elementTitle)\". Available: [\(availableText)]"
            )
        }

        guard isSafari(targetApp) else {
            let appName = targetApp?.name ?? targetApp?.bundleIdentifier ?? ""
            throw ComputerUseError.stateUnavailable(
                "AXPopUpButton [\(record.index)] '\(elementTitle)' has no AX children and target is '\(appName)' (not Safari) — no fallback available."
            )
        }

        try setSafariSelectViaJavaScript(
            elementIndex: record.index,
            elementTitle: elementTitle,
            value: value
        )
        return "✅ Selected '\(value)' in AXPopUpButton [\(record.index)] \"\(elementTitle)\" via Safari JavaScript."
    }

    private static func setSafariSelectViaJavaScript(
        elementIndex: Int,
        elementTitle: String,
        value: String
    ) throws {
        let encodedValue = percentEncodeUnreserved(value.lowercased())
        let javascript =
            "(function(){" +
            "var v=decodeURIComponent('\(encodedValue)');" +
            "var ss=document.querySelectorAll('select'),opts=[];" +
            "for(var i=0;i<ss.length;i++){" +
            "for(var j=0;j<ss[i].options.length;j++){" +
            "var t=ss[i].options[j].text.toLowerCase()," +
            "u=ss[i].options[j].value.toLowerCase();" +
            "opts.push(t+'|'+u);" +
            "if(t===v||u===v){" +
            "ss[i].value=ss[i].options[j].value;" +
            "ss[i].dispatchEvent(new Event('change',{bubbles:true}));" +
            "return 'SET:'+ss[i].value;}}}" +
            "return 'NOTFOUND:'+opts.join(',');" +
            "})()"
        let appleScript = "tell application \"Safari\" to do JavaScript \"\(javascript)\" in front document"

        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        process.arguments = ["-e", appleScript]
        let stdout = Pipe()
        let stderr = Pipe()
        process.standardOutput = stdout
        process.standardError = stderr

        do {
            try process.run()
        } catch {
            throw ComputerUseError.stateUnavailable("osascript launch failed: \(error)")
        }

        let deadline = Date().addingTimeInterval(10)
        while process.isRunning {
            if Date() >= deadline {
                kill(process.processIdentifier, SIGKILL)
                process.waitUntilExit()
                throw ComputerUseError.stateUnavailable("osascript timed out after 10 seconds")
            }
            Thread.sleep(forTimeInterval: 0.050)
        }

        process.waitUntilExit()
        let raw = String(data: stdout.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            ?? ""

        if raw.hasPrefix("SET:") {
            return
        }

        if raw.hasPrefix("NOTFOUND:") {
            let available = String(raw.dropFirst("NOTFOUND:".count))
            throw ComputerUseError.stateUnavailable(
                "No <option> matching '\(value)' found in any <select>. Available (text|value): \(available)"
            )
        }

        if raw.isEmpty && process.terminationStatus != 0 {
            let errorText = String(data: stderr.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                ?? ""
            throw ComputerUseError.stateUnavailable("osascript failed: \(errorText)")
        }

        throw ComputerUseError.stateUnavailable(
            "JavaScript returned unexpected output: \(String(raw.prefix(200))) for select [\(elementIndex)] '\(elementTitle)'"
        )
    }

    private static func setAXValue(_ value: CFTypeRef, on element: AXUIElement) -> AXError {
        AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, value)
    }

    private static func classifyWrite(
        before: String?,
        after: String?,
        requested: String,
        numeric: Bool
    ) -> (verified: Bool?, changed: Bool?) {
        guard let after else {
            return (nil, nil)
        }

        func matches(_ observed: String, _ expected: String) -> Bool {
            if observed == expected {
                return true
            }
            guard numeric,
                  let observedNumber = Double(observed.trimmingCharacters(in: .whitespacesAndNewlines)),
                  let expectedNumber = Double(expected.trimmingCharacters(in: .whitespacesAndNewlines))
            else {
                return false
            }
            let scale = max(max(abs(observedNumber), abs(expectedNumber)), 1)
            return abs(observedNumber - expectedNumber) <= 1e-9 * scale
        }

        return (
            matches(after, requested),
            before.map { !matches(after, $0) }
        )
    }

    private static func finalizedSetValueOutcome(
        _ initial: SetValueOutcome,
        targetIsWebContent: Bool
    ) -> SetValueOutcome {
        var outcome = initial
        if targetIsWebContent, outcome.verified == true {
            outcome.verified = false
            outcome.changed = nil
            outcome = SetValueOutcome(
                detail: outcome.detail
                    + " AXValue read-back is not trusted for web content; verify the renderer via screenshot.",
                verified: outcome.verified,
                changed: outcome.changed
            )
        }

        if outcome.verified != true, outcome.detail.hasPrefix("✅ Set") {
            outcome = SetValueOutcome(
                detail: "📨 Sent (unverified)" + String(outcome.detail.dropFirst("✅ Set".count)),
                verified: outcome.verified,
                changed: outcome.changed
            )
        }
        return outcome
    }

    private static func stepToValue(_ element: AXUIElement, target: Double) -> Bool {
        guard var current = axNumberValue(of: element, attribute: kAXValueAttribute as String) else {
            return false
        }

        var stepRadius = Double.ulpOfOne
        for _ in 0..<500 {
            if abs(current - target) <= stepRadius {
                return true
            }

            let action = current < target ? kAXIncrementAction as String : kAXDecrementAction as String
            _ = AXUIElementPerformAction(element, action as CFString)

            guard let next = axNumberValue(of: element, attribute: kAXValueAttribute as String) else {
                return false
            }

            if next == current {
                return false
            }

            let step = abs(next - current)
            if step > 0 {
                stepRadius = step / 2
            }
            current = next
        }

        return abs(current - target) <= stepRadius
    }

    private static func axValueForStringInput(_ value: String, existingValue: CFTypeRef?) -> CFTypeRef {
        guard let existingValue else {
            return value as CFString
        }

        if CFGetTypeID(existingValue) == CFBooleanGetTypeID() {
            let normalized = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if ["1", "true", "yes", "on"].contains(normalized) {
                return kCFBooleanTrue
            }
            if ["0", "false", "no", "off"].contains(normalized) {
                return kCFBooleanFalse
            }
            return value as CFString
        }

        if CFGetTypeID(existingValue) == CFNumberGetTypeID() {
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            if let integer = Int(trimmed) {
                return NSNumber(value: integer)
            }
            if let double = Double(trimmed), double.isFinite {
                return NSNumber(value: double)
            }
        }

        return value as CFString
    }

    private static func finiteNumber(from value: String) -> Double? {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let number = Double(trimmed), number.isFinite else {
            return nil
        }
        return number
    }

    private static func axNumberValue(of element: AXUIElement, attribute: String) -> Double? {
        guard let value = attributeValue(of: element, attribute: attribute),
              CFGetTypeID(value) == CFNumberGetTypeID(),
              let number = value as? NSNumber
        else {
            return nil
        }

        let double = number.doubleValue
        return double.isFinite ? double : nil
    }

    private static func isSafari(_ app: RunningAppDescriptor?) -> Bool {
        app?.name == "Safari" || app?.bundleIdentifier == "com.apple.Safari"
    }

    private static func percentEncodeUnreserved(_ value: String) -> String {
        var encoded = ""
        encoded.reserveCapacity(value.utf8.count * 3)

        for byte in value.utf8 {
            if isUnreservedURLByte(byte) {
                encoded.append(Character(UnicodeScalar(Int(byte))!))
            } else {
                encoded.append("%")
                encoded.append(hexDigit(byte >> 4))
                encoded.append(hexDigit(byte & 0x0f))
            }
        }

        return encoded
    }

    private static func isUnreservedURLByte(_ byte: UInt8) -> Bool {
        (byte >= 65 && byte <= 90)
            || (byte >= 97 && byte <= 122)
            || (byte >= 48 && byte <= 57)
            || byte == 45
            || byte == 46
            || byte == 95
            || byte == 126
    }

    private static func hexDigit(_ value: UInt8) -> Character {
        Array("0123456789ABCDEF")[Int(value)]
    }

    private static func isSettableForSetValue(element: AXUIElement, attribute: String) throws -> Bool {
        var settable = DarwinBoolean(false)
        let result = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
        return try AccessibilityActions.valueAttributeIsSettable(
            result: result,
            settable: settable.boolValue,
            attribute: attribute
        )
    }

    private static func axStringValuePreservingEmpty(of element: AXUIElement, attribute: String) -> String? {
        guard let value = attributeValue(of: element, attribute: attribute) else {
            return nil
        }

        guard CFGetTypeID(value) == CFStringGetTypeID() else {
            return nil
        }

        return value as? String
    }

    private static func liveAXStringValuePreservingEmpty(
        of element: AXUIElement,
        attribute: String
    ) -> String? {
        var value: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
        guard result == .success,
              let value,
              CFGetTypeID(value) == CFStringGetTypeID()
        else {
            return nil
        }
        return value as? String
    }

    private static func liveAXValueStringForVerification(
        of element: AXUIElement,
        attribute: String
    ) -> String? {
        var value: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
        guard result == .success, let value else {
            return nil
        }

        if CFGetTypeID(value) == CFStringGetTypeID() {
            return value as? String
        }

        if CFGetTypeID(value) == CFNumberGetTypeID(),
           let number = value as? NSNumber,
           number.doubleValue.isFinite
        {
            return number.stringValue
        }

        return nil
    }

    private static func targetInWebArea(_ element: AXUIElement) -> Bool {
        var current = element
        for _ in 0..<40 {
            let role = liveAXStringValuePreservingEmpty(
                of: current,
                attribute: kAXRoleAttribute as String
            )
            if role == axWebAreaRole {
                return true
            }
            if role == kAXWindowRole as String
                || role == kAXApplicationRole as String
                || role == nil
            {
                return false
            }

            guard let parent = liveAXElement(of: current, attribute: kAXParentAttribute as String) else {
                return false
            }
            current = parent
        }
        return false
    }

    private static func liveAXElement(of element: AXUIElement, attribute: String) -> AXUIElement? {
        var value: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
        guard result == .success,
              let value,
              CFGetTypeID(value) == AXUIElementGetTypeID()
        else {
            return nil
        }
        return (value as! AXUIElement)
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

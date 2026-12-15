import Foundation

func canonicalElementReference(
    in arguments: [String: Any],
    toolName: String
) throws -> String? {
    let token = try optionalElementReferenceString("element_token", in: arguments)
    let snapshotID = try optionalElementReferenceString("snapshot_id", in: arguments)
    let index = try optionalElementReferenceIndex(in: arguments)

    switch (index, token, snapshotID) {
    case (nil, nil, nil):
        return nil
    case (nil, nil, .some):
        throw ComputerUseError.invalidArguments(
            "\(toolName): snapshot_id requires element_index"
        )
    case (.some, nil, nil):
        throw ComputerUseError.invalidArguments(
            "\(toolName): bare element_index is not accepted; pass element_token, or snapshot_id together with element_index"
        )
    case (let index?, nil, let snapshotID?):
        return "\(snapshotID):\(index)"
    case (let suppliedIndex, let token?, let suppliedSnapshotID):
        guard let parsed = parseElementReferenceToken(token),
              suppliedIndex.map({ $0 == parsed.index }) ?? true,
              suppliedSnapshotID.map({ $0 == parsed.snapshotID }) ?? true
        else {
            throw ComputerUseError.invalidArguments(
                "\(toolName): element_token conflicts with element_index or snapshot_id, or has invalid format"
            )
        }
        return token
    }
}

private func optionalElementReferenceString(
    _ key: String,
    in arguments: [String: Any]
) throws -> String? {
    guard let rawValue = arguments[key] else {
        return nil
    }
    guard let value = rawValue as? String, !value.isEmpty else {
        throw ComputerUseError.invalidArguments("Argument `\(key)` must be a non-empty string.")
    }
    return value
}

private func optionalElementReferenceIndex(in arguments: [String: Any]) throws -> Int? {
    guard let rawValue = arguments["element_index"] else {
        return nil
    }
    guard let number = rawValue as? NSNumber,
          CFGetTypeID(number as CFTypeRef) != CFBooleanGetTypeID(),
          !CFNumberIsFloatType(number)
    else {
        throw ComputerUseError.invalidArguments("Argument `element_index` must be a non-negative integer.")
    }
    let value = number.int64Value
    guard value >= 0 else {
        throw ComputerUseError.invalidArguments("Argument `element_index` must be a non-negative integer.")
    }
    return Int(value)
}

private func parseElementReferenceToken(_ token: String) -> (snapshotID: String, index: Int)? {
    guard let separator = token.lastIndex(of: ":"),
          separator != token.startIndex,
          token.index(after: separator) != token.endIndex,
          let index = Int(token[token.index(after: separator)...]),
          index >= 0
    else {
        return nil
    }
    return (String(token[..<separator]), index)
}

public protocol ComputerUseToolServicing: Sendable {
    func listApps() -> ToolCallResult
    func listAllApps() -> ToolCallResult
    func getAppState(app query: String, showFullText: Bool) throws -> ToolCallResult
    func click(app query: String, elementIndex: String?, x: Double?, y: Double?, clickCount: Int, mouseButton: String) throws -> ToolCallResult
    func performSecondaryAction(app query: String, elementIndex: String, action: String) throws -> ToolCallResult
    func scroll(
        app query: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        deltaX: Int32,
        deltaY: Int32
    ) throws -> ToolCallResult
    func drag(app query: String, fromX: Double, fromY: Double, toX: Double, toY: Double) throws -> ToolCallResult
    func typeText(
        app query: String?,
        text: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        scope: TypeTextScope,
        deliveryMode: TextDeliveryMode,
        delayMilliseconds: Int
    ) throws -> ToolCallResult
    func pressKey(app query: String, key: String) throws -> ToolCallResult
    func setValue(app query: String, elementIndex: String, value: String) throws -> ToolCallResult
}

public protocol ComputerUsePostActionObservationConfigurable: AnyObject {
    var postActionObservationEnabled: Bool { get set }
}

public final class ComputerUseToolDispatcher {
    private let service: any ComputerUseToolServicing

    public init(service: any ComputerUseToolServicing) {
        self.service = service
    }

    public func callTool(name: String, arguments: [String: Any]) throws -> ToolCallResult {
        do {
            return try callToolPreservingActionEvidence(
                name: name,
                arguments: arguments
            )
        } catch let failure as ComputerUsePostActionObservationFailure {
            throw failure.underlying
        }
    }

    package func callToolPreservingActionEvidence(
        name: String,
        arguments: [String: Any]
    ) throws -> ToolCallResult {
        guard let toolName = ComputerUseToolName(rawValue: name) else {
            throw ComputerUseError.unsupportedTool(name)
        }

        switch toolName {
        case .listApps:
            switch try optionalString("scope", in: arguments) {
            case nil:
                return service.listApps()
            case "all":
                return service.listAllApps()
            case let scope?:
                throw ComputerUseError.invalidArguments("unsupported list_apps scope '\(scope)'")
            }
        case .getAppState:
            return try service.getAppState(
                app: requireString("app", in: arguments),
                showFullText: try optionalBool("show_full_text", in: arguments) ?? false
            )
        case .click:
            let app = try requireString("app", in: arguments)
            let elementIndex = try canonicalElementReference(in: arguments, toolName: toolName.rawValue)
            let x = try optionalDouble("x", in: arguments)
            let y = try optionalDouble("y", in: arguments)
            let hasXY = x != nil && y != nil
            let hasPartialXY = (x != nil) != (y != nil)

            if hasPartialXY {
                throw ComputerUseError.invalidArguments("Provide both x and y together, not just one.")
            }
            if elementIndex != nil && hasXY {
                throw ComputerUseError.invalidArguments("Provide either an element reference or (x, y), not both.")
            }
            if elementIndex == nil && !hasXY {
                throw ComputerUseError.invalidArguments("Provide element_token, or snapshot_id together with element_index, or (x, y) to address the click target.")
            }

            return try service.click(
                app: app,
                elementIndex: elementIndex,
                x: x,
                y: y,
                clickCount: try optionalClickCount(in: arguments) ?? 1,
                mouseButton: try optionalString("mouse_button", in: arguments) ?? "left"
            )
        case .performSecondaryAction:
            return try service.performSecondaryAction(
                app: requireString("app", in: arguments),
                elementIndex: try requireElementReference(in: arguments, toolName: toolName.rawValue),
                action: requireString("action", in: arguments)
            )
        case .scroll:
            let app = try requireString("app", in: arguments)
            let elementIndex = try canonicalElementReference(in: arguments, toolName: toolName.rawValue)
            let x = try optionalDouble("x", in: arguments)
            let y = try optionalDouble("y", in: arguments)
            let hasXY = x != nil && y != nil
            let hasPartialXY = (x != nil) != (y != nil)

            if hasPartialXY {
                throw ComputerUseError.invalidArguments("Provide both x and y together, not just one.")
            }
            if elementIndex != nil && hasXY {
                throw ComputerUseError.invalidArguments("Provide either an element reference or (x, y), not both.")
            }
            if elementIndex == nil && !hasXY {
                throw ComputerUseError.invalidArguments("Provide element_token, or snapshot_id together with element_index, or (x, y) to address the scroll target.")
            }
            if let x, !x.isFinite {
                throw ComputerUseError.invalidArguments("Scroll coordinates must be finite.")
            }
            if let y, !y.isFinite {
                throw ComputerUseError.invalidArguments("Scroll coordinates must be finite.")
            }
            let deltaX = try requireInt32("delta_x", in: arguments)
            let deltaY = try requireInt32("delta_y", in: arguments)
            if deltaX == 0, deltaY == 0 {
                throw ComputerUseError.invalidArguments("delta_x and delta_y cannot both be zero.")
            }

            return try service.scroll(
                app: app,
                elementIndex: elementIndex,
                x: x,
                y: y,
                deltaX: deltaX,
                deltaY: deltaY
            )
        case .drag:
            return try service.drag(
                app: requireString("app", in: arguments),
                fromX: requireDouble("from_x", in: arguments),
                fromY: requireDouble("from_y", in: arguments),
                toX: requireDouble("to_x", in: arguments),
                toY: requireDouble("to_y", in: arguments)
            )
        case .typeText:
            let elementIndex = try canonicalElementReference(
                in: arguments,
                toolName: toolName.rawValue
            )
            let x = try optionalDouble("x", in: arguments)
            let y = try optionalDouble("y", in: arguments)
            guard (x != nil) == (y != nil) else {
                throw ComputerUseError.invalidArguments(
                    "Provide both x and y together, not just one."
                )
            }
            guard elementIndex == nil || x == nil else {
                throw ComputerUseError.invalidArguments(
                    "Provide either an element reference or (x, y), not both."
                )
            }
            let scope: TypeTextScope
            switch try optionalString("scope", in: arguments) {
            case nil, TypeTextScope.exactWindow.rawValue:
                scope = .exactWindow
            case TypeTextScope.processFocused.rawValue:
                scope = .processFocused
            case TypeTextScope.desktopFrontmost.rawValue:
                scope = .desktopFrontmost
            case let value?:
                throw ComputerUseError.invalidArguments(
                    "unsupported type_text scope '\(value)'"
                )
            }
            if let x, !x.isFinite {
                throw ComputerUseError.invalidArguments(
                    "type_text coordinates must be finite."
                )
            }
            if let y, !y.isFinite {
                throw ComputerUseError.invalidArguments(
                    "type_text coordinates must be finite."
                )
            }
            let deliveryMode: TextDeliveryMode
            switch try optionalString("delivery_mode", in: arguments) {
            case nil, TextDeliveryMode.background.rawValue:
                deliveryMode = .background
            case TextDeliveryMode.foreground.rawValue:
                deliveryMode = .foreground
            case let value?:
                throw ComputerUseError.invalidArguments(
                    "unsupported type_text delivery_mode '\(value)'"
                )
            }
            let app = try optionalString("app", in: arguments)
            switch scope {
            case .exactWindow:
                guard let app, !app.isEmpty else {
                    throw ComputerUseError.missingArgument("app")
                }
            case .processFocused:
                guard let app, !app.isEmpty else {
                    throw ComputerUseError.missingArgument("app")
                }
                guard elementIndex == nil, x == nil else {
                    throw ComputerUseError.invalidArguments(
                        "process_focused type_text uses the process's current focus and does not accept an element reference or coordinates."
                    )
                }
                guard deliveryMode == .background else {
                    throw ComputerUseError.invalidArguments(
                        "process_focused type_text cannot use foreground delivery because it has no exact window to activate and restore."
                    )
                }
            case .desktopFrontmost:
                guard app == nil else {
                    throw ComputerUseError.invalidArguments(
                        "desktop_frontmost type_text targets the current frontmost application; omit app."
                    )
                }
                guard elementIndex == nil, x == nil else {
                    throw ComputerUseError.invalidArguments(
                        "desktop_frontmost type_text uses the current desktop focus and does not accept an element reference or coordinates."
                    )
                }
                guard deliveryMode == .background else {
                    throw ComputerUseError.invalidArguments(
                        "desktop_frontmost type_text cannot use foreground delivery because it does not activate or restore a window."
                    )
                }
            }
            return try service.typeText(
                app: app,
                text: requireString("text", in: arguments, allowEmpty: true),
                elementIndex: elementIndex,
                x: x,
                y: y,
                scope: scope,
                deliveryMode: deliveryMode,
                delayMilliseconds: try optionalBoundedInteger(
                    "delay_ms",
                    in: arguments,
                    range: 0...TypeTextConfiguration.maximumDelayMilliseconds
                ) ?? TypeTextConfiguration.defaultDelayMilliseconds
            )
        case .pressKey:
            return try service.pressKey(
                app: requireString("app", in: arguments),
                key: requireString("key", in: arguments)
            )
        case .setValue:
            return try service.setValue(
                app: requireString("app", in: arguments),
                elementIndex: try requireElementReference(in: arguments, toolName: toolName.rawValue),
                value: requireString("value", in: arguments, allowEmpty: true)
            )
        }
    }

    public func callToolAsResult(name: String, arguments: [String: Any]) -> ToolCallResult {
        do {
            return try callTool(name: name, arguments: arguments)
        } catch let error as ComputerUseError {
            return ToolCallResult.text(
                error.errorDescription ?? String(describing: error),
                isError: error.toolResultIsError
            )
        } catch {
            let message = (error as? LocalizedError)?.errorDescription ?? String(describing: error)
            return ToolCallResult.text(message, isError: true)
        }
    }

    private func requireString(
        _ key: String,
        in arguments: [String: Any],
        allowEmpty: Bool = false
    ) throws -> String {
        guard let value = arguments[key] as? String, allowEmpty || !value.isEmpty else {
            throw ComputerUseError.missingArgument(key)
        }

        return value
    }

    private func optionalString(_ key: String, in arguments: [String: Any]) throws -> String? {
        guard let rawValue = arguments[key] else {
            return nil
        }
        guard let value = rawValue as? String else {
            throw ComputerUseError.invalidArguments("Argument `\(key)` must be a string.")
        }
        return value
    }

    private func optionalBool(_ key: String, in arguments: [String: Any]) throws -> Bool? {
        guard arguments[key] != nil else {
            return nil
        }
        if let bool = arguments[key] as? Bool {
            return bool
        }

        if let number = arguments[key] as? NSNumber,
           CFGetTypeID(number as CFTypeRef) == CFBooleanGetTypeID()
        {
            return number.boolValue
        }

        throw ComputerUseError.invalidArguments("Argument `\(key)` must be a boolean.")
    }

    private func requireElementReference(
        in arguments: [String: Any],
        toolName: String
    ) throws -> String {
        guard let value = try canonicalElementReference(in: arguments, toolName: toolName) else {
            throw ComputerUseError.invalidArguments(
                "\(toolName): pass element_token, or snapshot_id together with element_index"
            )
        }

        return value
    }

    private func requireDouble(_ key: String, in arguments: [String: Any]) throws -> Double {
        guard let value = try optionalDouble(key, in: arguments) else {
            throw ComputerUseError.missingArgument(key)
        }

        return value
    }

    private func optionalDouble(_ key: String, in arguments: [String: Any]) throws -> Double? {
        guard arguments[key] != nil else {
            return nil
        }
        if let number = arguments[key] as? NSNumber,
           CFGetTypeID(number as CFTypeRef) == CFBooleanGetTypeID()
        {
            throw ComputerUseError.invalidArguments("Argument `\(key)` must be a number.")
        }

        if let double = arguments[key] as? Double {
            return double
        }

        if let integer = arguments[key] as? Int {
            return Double(integer)
        }

        if let number = arguments[key] as? NSNumber {
            return number.doubleValue
        }

        throw ComputerUseError.invalidArguments("Argument `\(key)` must be a number.")
    }

    private func optionalInt(_ key: String, in arguments: [String: Any]) -> Int? {
        if let number = arguments[key] as? NSNumber,
           CFGetTypeID(number as CFTypeRef) == CFBooleanGetTypeID()
        {
            return nil
        }

        if let integer = arguments[key] as? Int {
            return integer
        }

        if let number = arguments[key] as? NSNumber {
            return normalizedIntNumber(number.doubleValue)
        }

        if let double = arguments[key] as? Double {
            return normalizedIntNumber(double)
        }

        return nil
    }

    private func optionalBoundedInteger(
        _ key: String,
        in arguments: [String: Any],
        range: ClosedRange<Int>
    ) throws -> Int? {
        guard let rawValue = arguments[key] else {
            return nil
        }
        guard let number = rawValue as? NSNumber,
              CFGetTypeID(number as CFTypeRef) != CFBooleanGetTypeID(),
              !CFNumberIsFloatType(number)
        else {
            throw ComputerUseError.invalidArguments(
                "Argument `\(key)` must be an integer."
            )
        }
        let value = number.int64Value
        guard value >= Int64(range.lowerBound),
              value <= Int64(range.upperBound)
        else {
            throw ComputerUseError.invalidArguments(
                "Argument `\(key)` must be between \(range.lowerBound) and \(range.upperBound)."
            )
        }
        return Int(value)
    }

    private func optionalClickCount(in arguments: [String: Any]) throws -> Int? {
        guard arguments["click_count"] != nil else {
            return nil
        }

        guard let value = optionalInt("click_count", in: arguments) else {
            throw ComputerUseError.invalidArguments("click_count must be an integer. Omit it to use the default of 1.")
        }

        guard value >= 1 else {
            throw ComputerUseError.invalidArguments("click_count must be at least 1.")
        }

        return value
    }

    private func requireInt32(_ key: String, in arguments: [String: Any]) throws -> Int32 {
        guard let rawValue = arguments[key] else {
            throw ComputerUseError.missingArgument(key)
        }

        let value: Double?
        if let number = rawValue as? NSNumber,
           CFGetTypeID(number as CFTypeRef) != CFBooleanGetTypeID()
        {
            value = number.doubleValue
        } else if let double = rawValue as? Double {
            value = double
        } else if let integer = rawValue as? Int {
            value = Double(integer)
        } else {
            value = nil
        }

        guard let value,
              value.isFinite,
              value.rounded(.towardZero) == value,
              value >= Double(Int32.min),
              value <= Double(Int32.max)
        else {
            throw ComputerUseError.invalidArguments(
                "Argument `\(key)` must be an integer in the Int32 range."
            )
        }
        return Int32(value)
    }

    private func normalizedIntNumber(_ value: Double) -> Int? {
        guard value.isFinite, value.rounded(.towardZero) == value else {
            return nil
        }

        guard value >= Double(Int.min), value <= Double(Int.max) else {
            return nil
        }

        return Int(value)
    }
}

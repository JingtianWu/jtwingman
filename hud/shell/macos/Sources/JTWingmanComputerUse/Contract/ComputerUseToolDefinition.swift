public struct ToolDefinition: @unchecked Sendable {
    public let name: String
    public let description: String
    public let annotations: [String: Any]
    public let inputSchema: [String: Any]

    public init(name: String, description: String, annotations: [String: Any], inputSchema: [String: Any]) {
        self.name = name
        self.description = description
        self.annotations = annotations
        self.inputSchema = inputSchema
    }

    public var asDictionary: [String: Any] {
        var dictionary: [String: Any] = [
            "name": name,
            "description": description,
            "inputSchema": inputSchema,
        ]

        if !annotations.isEmpty {
            dictionary["annotations"] = annotations
        }

        return dictionary
    }
}

public enum ComputerUseToolName: String, CaseIterable, Sendable {
    case click
    case drag
    case getAppState = "get_app_state"
    case listApps = "list_apps"
    case performSecondaryAction = "perform_secondary_action"
    case pressKey = "press_key"
    case scroll
    case setValue = "set_value"
    case typeText = "type_text"
}

public enum TextDeliveryMode: String, Sendable {
    case background
    case foreground
}

public enum TypeTextScope: String, Sendable {
    case exactWindow = "exact_window"
    case processFocused = "process_focused"
    case desktopFrontmost = "desktop_frontmost"
}

public enum TypeTextConfiguration {
    public static let defaultDelayMilliseconds = 8
    public static let maximumDelayMilliseconds = 200
}

public enum ToolDefinitions {
    public static let all: [ToolDefinition] = ComputerUseToolName.allCases.map(\.toolDefinition)
}

private extension ComputerUseToolName {
    var toolDefinition: ToolDefinition {
        switch self {
        case .click:
            return ToolDefinition(
                name: rawValue,
                description: "Click an element by snapshot-bound reference or pixel coordinates from screenshot.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "element_token": stringProperty(description: "Preferred opaque element token"),
                        "element_index": integerProperty(description: "Element index; requires snapshot_id", minimum: 0),
                        "snapshot_id": stringProperty(description: "Snapshot identifier; requires element_index"),
                        "x": numberProperty(description: "X coordinate in screenshot pixel coordinates"),
                        "y": numberProperty(description: "Y coordinate in screenshot pixel coordinates"),
                        "click_count": integerProperty(
                            description: "Number of clicks. Defaults to 1",
                            minimum: 1
                        ),
                        "mouse_button": stringProperty(
                            description: "Mouse button to click. Defaults to left.",
                            enumValues: ["left", "right", "middle"]
                        ),
                    ],
                    required: ["app"]
                )
            )
        case .drag:
            return ToolDefinition(
                name: rawValue,
                description: "Drag from one screenshot-pixel point to another.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "from_x": numberProperty(description: "Start X in screenshot pixel coordinates"),
                        "from_y": numberProperty(description: "Start Y in screenshot pixel coordinates"),
                        "to_x": numberProperty(description: "End X in screenshot pixel coordinates"),
                        "to_y": numberProperty(description: "End Y in screenshot pixel coordinates"),
                    ],
                    required: ["app", "from_x", "from_y", "to_x", "to_y"]
                )
            )
        case .getAppState:
            return ToolDefinition(
                name: rawValue,
                description: "Start an app use session if needed, then get the state of the app's key window and return a screenshot and accessibility tree. This must be called once per assistant turn before interacting with the app.",
                annotations: readOnlyAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "show_full_text": booleanProperty(description: "Return full accessibility text without the default 500 character truncation. Defaults to false."),
                    ],
                    required: ["app"]
                )
            )
        case .listApps:
            return ToolDefinition(
                name: rawValue,
                description: "List the apps on this computer. Returns the set of apps that are currently running, as well as any that have been used in the last 14 days, including details on usage frequency.",
                annotations: readOnlyAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "scope": stringProperty(
                            description: "Use `all` to return all installed user-facing apps on this computer.",
                            enumValues: ["all"]
                        ),
                    ],
                    required: []
                )
            )
        case .performSecondaryAction:
            return ToolDefinition(
                name: rawValue,
                description: "Invoke a secondary accessibility action exposed by an element.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "element_token": stringProperty(description: "Preferred opaque element token"),
                        "element_index": integerProperty(description: "Element index; requires snapshot_id", minimum: 0),
                        "snapshot_id": stringProperty(description: "Snapshot identifier; requires element_index"),
                        "action": stringProperty(description: "Secondary accessibility action name"),
                    ],
                    required: ["app", "action"]
                )
            )
        case .pressKey:
            return ToolDefinition(
                name: rawValue,
                description: "Press a key or key-combination on the keyboard, including modifier and navigation keys.\n  - This supports xdotool's `key` syntax.\n  - Examples: \"a\", \"Return\", \"Tab\", \"super+c\", \"Up\", \"KP_0\" (for the numpad 0 key).",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "key": stringProperty(description: "Key or key combination to press"),
                    ],
                    required: ["app", "key"]
                )
            )
        case .scroll:
            return ToolDefinition(
                name: rawValue,
                description: "Scroll an element or screenshot coordinate target by signed pixel deltas.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "element_token": stringProperty(description: "Preferred opaque element token"),
                        "element_index": integerProperty(description: "Element index; requires snapshot_id", minimum: 0),
                        "snapshot_id": stringProperty(description: "Snapshot identifier; requires element_index"),
                        "x": numberProperty(description: "X coordinate in screenshot pixel coordinates"),
                        "y": numberProperty(description: "Y coordinate in screenshot pixel coordinates"),
                        "delta_x": integerProperty(
                            description: "Horizontal scroll distance in pixels. Positive values scroll right and reveal content on the right; negative values scroll left and reveal content on the left. Reference magnitudes, not limits: 1 is small, 10 is normal, and 50 is large.",
                            minimum: Int(Int32.min),
                            maximum: Int(Int32.max)
                        ),
                        "delta_y": integerProperty(
                            description: "Vertical scroll distance in pixels. Positive values scroll down and reveal content below; negative values scroll up and reveal content above. Reference magnitudes, not limits: 30 is small, 120 is normal, and 600 is large.",
                            minimum: Int(Int32.min),
                            maximum: Int(Int32.max)
                        ),
                    ],
                    required: ["app", "delta_x", "delta_y"]
                )
            )
        case .setValue:
            return ToolDefinition(
                name: rawValue,
                description: "Set the value of a settable accessibility element.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier"),
                        "element_token": stringProperty(description: "Preferred opaque element token"),
                        "element_index": integerProperty(description: "Element index; requires snapshot_id", minimum: 0),
                        "snapshot_id": stringProperty(description: "Snapshot identifier; requires element_index"),
                        "value": stringProperty(description: "Value to assign"),
                    ],
                    required: ["app", "value"]
                )
            )
        case .typeText:
            return ToolDefinition(
                name: rawValue,
                description: "Insert literal text through one bounded, non-idempotent transaction. Target a snapshot-bound element, an atomic pixel-focus coordinate, or the live focused element. Background delivery is the default; use foreground when a structured refusal requires it, or after an unverified background result and a fresh screenshot proves the text is absent. Web accessibility readback is not independent renderer evidence: follow the structured escalation, and never repeat a pixel-focus rung that already ran.",
                annotations: defaultAnnotations(),
                inputSchema: objectSchema(
                    properties: [
                        "app": stringProperty(description: "App name or bundle identifier. Required for exact_window and process_focused; omit for desktop_frontmost."),
                        "text": stringProperty(description: "Literal text to type"),
                        "element_token": stringProperty(description: "Preferred snapshot-bound text element token"),
                        "element_index": integerProperty(description: "Text element index; requires snapshot_id", minimum: 0),
                        "snapshot_id": stringProperty(description: "Snapshot identifier; requires element_index"),
                        "x": numberProperty(description: "Screenshot-pixel X for atomic focus-click then type"),
                        "y": numberProperty(description: "Screenshot-pixel Y for atomic focus-click then type"),
                        "delay_ms": integerProperty(
                            description: "Additional bounded pacing between synthesized graphemes. Defaults to 8 ms.",
                            minimum: 0,
                            maximum: TypeTextConfiguration.maximumDelayMilliseconds
                        ),
                        "delivery_mode": stringProperty(
                            description: "Delivery rung. `background` (default) selects one safe semantic or keyboard actuator without fronting. `foreground` requires proof that the exact window became frontmost and focused, types once, then verifies exact restoration.",
                            enumValues: ["background", "foreground"]
                        ),
                        "scope": stringProperty(
                            description: "Target scope. `exact_window` (default) uses the current snapshot and exact-window guarantees. `process_focused` sends to the named running process's current focus without a window guarantee. `desktop_frontmost` sends to the current frontmost application. The two best-effort scopes are always unverifiable and never entered automatically.",
                            enumValues: TypeTextScope.allRawValues
                        ),
                    ],
                    required: ["text"]
                )
            )
        }
    }
}

private extension TypeTextScope {
    static var allRawValues: [String] {
        [
            TypeTextScope.exactWindow.rawValue,
            TypeTextScope.processFocused.rawValue,
            TypeTextScope.desktopFrontmost.rawValue,
        ]
    }
}

private func objectSchema(properties: [String: Any], required: [String]) -> [String: Any] {
    var schema: [String: Any] = [
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    ]

    if !required.isEmpty {
        schema["required"] = required
    }

    return schema
}

private func defaultAnnotations() -> [String: Any] {
    [
        "destructiveHint": false,
        "openWorldHint": false,
    ]
}

private func readOnlyAnnotations() -> [String: Any] {
    [
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false,
        "readOnlyHint": true,
    ]
}

private func stringProperty(description: String, enumValues: [String]? = nil) -> [String: Any] {
    var property: [String: Any] = [
        "type": "string",
        "description": description,
    ]

    if let enumValues {
        property["enum"] = enumValues
    }

    return property
}

private func booleanProperty(description: String) -> [String: Any] {
    [
        "type": "boolean",
        "description": description,
    ]
}

private func integerProperty(
    description: String,
    minimum: Int? = nil,
    maximum: Int? = nil
) -> [String: Any] {
    var property: [String: Any] = [
        "type": "integer",
        "description": description,
    ]

    if let minimum {
        property["minimum"] = minimum
    }
    if let maximum {
        property["maximum"] = maximum
    }

    return property
}

private func numberProperty(
    description: String,
    exclusiveMinimum: Double? = nil,
    maximum: Double? = nil
) -> [String: Any] {
    var property: [String: Any] = [
        "type": "number",
        "description": description,
    ]

    if let exclusiveMinimum {
        property["exclusiveMinimum"] = exclusiveMinimum
    }
    if let maximum {
        property["maximum"] = maximum
    }

    return property
}

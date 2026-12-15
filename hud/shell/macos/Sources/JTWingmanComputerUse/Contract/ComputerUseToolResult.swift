import Foundation

public enum ToolResultStructuredValue: Sendable, Equatable {
    case null
    case bool(Bool)
    case integer(Int64)
    case number(Double)
    case string(String)
    case array([ToolResultStructuredValue])
    case object([String: ToolResultStructuredValue])

    var asAny: Any {
        switch self {
        case .null:
            return NSNull()
        case .bool(let value):
            return value
        case .integer(let value):
            return value
        case .number(let value):
            return value
        case .string(let value):
            return value
        case .array(let values):
            return values.map(\.asAny)
        case .object(let values):
            return values.mapValues(\.asAny)
        }
    }
}

public enum ToolResultContentItem: Sendable {
    case text(String)
    case image(data: String, mimeType: String)

    public static func pngImage(_ data: Data) -> ToolResultContentItem {
        .image(data: data.base64EncodedString(), mimeType: "image/png")
    }

    var asDictionary: [String: Any] {
        switch self {
        case .text(let text):
            return [
                "type": "text",
                "text": text,
            ]
        case .image(let data, let mimeType):
            return [
                "type": "image",
                "data": data,
                "mimeType": mimeType,
            ]
        }
    }
}

public struct ToolCallResult: Sendable {
    public let content: [ToolResultContentItem]
    public let structuredContent: [String: ToolResultStructuredValue]?
    public let isError: Bool

    public init(
        content: [ToolResultContentItem],
        structuredContent: [String: ToolResultStructuredValue]? = nil,
        isError: Bool = false
    ) {
        self.content = content
        self.structuredContent = structuredContent
        self.isError = isError
    }

    public var primaryText: String? {
        for item in content {
            if case .text(let text) = item {
                return text
            }
        }
        return nil
    }

    public var asDictionary: [String: Any] {
        var result: [String: Any] = [
            "content": content.map(\.asDictionary),
            "isError": isError,
        ]
        if let structuredContent {
            result["structuredContent"] = structuredContent.mapValues(\.asAny)
        }
        return result
    }

    public static func text(_ text: String, isError: Bool = false) -> ToolCallResult {
        ToolCallResult(content: [.text(text)], isError: isError)
    }
}

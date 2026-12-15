import CoreFoundation
import Foundation

public enum JSONValue: Sendable, Equatable, Codable {
    static let realtimeMaximumByteCount = 16 * 1024 * 1024
    static let realtimeMaximumNestingDepth = 128

    case object([String: JSONValue])
    case array([JSONValue])
    case string(String)
    case integer(Int)
    case number(Double)
    case bool(Bool)
    case null

    public init(from decoder: any Decoder) throws {
        let container = try decoder.singleValueContainer()

        if container.decodeNil() {
            self = .null
        } else if let value = try? container.decode(Bool.self) {
            self = .bool(value)
        } else if let value = try? container.decode(Int.self) {
            self = .integer(value)
        } else if let value = try? container.decode(Double.self) {
            self = .number(value)
        } else if let value = try? container.decode(String.self) {
            self = .string(value)
        } else if let value = try? container.decode([String: JSONValue].self) {
            self = .object(value)
        } else if let value = try? container.decode([JSONValue].self) {
            self = .array(value)
        } else {
            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "Value is not valid JSON."
            )
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()

        switch self {
        case .object(let value):
            try container.encode(value)
        case .array(let value):
            try container.encode(value)
        case .string(let value):
            try container.encode(value)
        case .integer(let value):
            try container.encode(value)
        case .number(let value):
            try container.encode(value)
        case .bool(let value):
            try container.encode(value)
        case .null:
            try container.encodeNil()
        }
    }

    public func encodedData(prettyPrinted: Bool = false) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        if prettyPrinted {
            encoder.outputFormatting.insert(.prettyPrinted)
        }
        return try encoder.encode(self)
    }

    public func encodedString(prettyPrinted: Bool = false) throws -> String {
        let data = try encodedData(prettyPrinted: prettyPrinted)
        guard let string = String(data: data, encoding: .utf8) else {
            throw JSONValueEncodingError.invalidUTF8
        }
        return string
    }

    public var objectValue: [String: JSONValue]? {
        guard case .object(let value) = self else { return nil }
        return value
    }

    public var arrayValue: [JSONValue]? {
        guard case .array(let value) = self else { return nil }
        return value
    }

    public var stringValue: String? {
        guard case .string(let value) = self else { return nil }
        return value
    }

    public var integerValue: Int? {
        switch self {
        case .integer(let value):
            value
        case .number(let value) where value.rounded() == value:
            Int(exactly: value)
        default:
            nil
        }
    }

    public var numberValue: Double? {
        switch self {
        case .integer(let value):
            Double(value)
        case .number(let value):
            value
        default:
            nil
        }
    }

    public var boolValue: Bool? {
        guard case .bool(let value) = self else { return nil }
        return value
    }

    public subscript(key: String) -> JSONValue? {
        objectValue?[key]
    }

    var foundationValue: Any {
        switch self {
        case .object(let value):
            return value.mapValues(\.foundationValue)
        case .array(let value):
            return value.map(\.foundationValue)
        case .string(let value):
            return value
        case .integer(let value):
            return value
        case .number(let value):
            return value
        case .bool(let value):
            return value
        case .null:
            return NSNull()
        }
    }

    static func fromFoundationValue(_ value: Any) throws -> JSONValue {
        try fromFoundationObject(
            value,
            depth: 0,
            maximumNestingDepth: realtimeMaximumNestingDepth
        )
    }

    static func decodedRealtimeJSON(from data: Data) throws -> JSONValue {
        try decodedFoundationJSON(
            from: data,
            maximumByteCount: realtimeMaximumByteCount,
            maximumNestingDepth: realtimeMaximumNestingDepth
        )
    }

    static func decodedFoundationJSON(
        from data: Data,
        maximumByteCount: Int,
        maximumNestingDepth: Int
    ) throws -> JSONValue {
        guard maximumByteCount >= 0,
              maximumNestingDepth >= 0,
              data.count <= maximumByteCount
        else {
            throw JSONValueDecodingError.limitExceeded
        }
        let object = try JSONSerialization.jsonObject(
            with: data,
            options: [.fragmentsAllowed]
        )
        return try fromFoundationObject(
            object,
            depth: 0,
            maximumNestingDepth: maximumNestingDepth
        )
    }

    private static func fromFoundationObject(
        _ object: Any,
        depth: Int,
        maximumNestingDepth: Int
    ) throws -> JSONValue {
        guard depth <= maximumNestingDepth else {
            throw JSONValueDecodingError.limitExceeded
        }
        let typeID = CFGetTypeID(object as CFTypeRef)
        if typeID == CFNullGetTypeID() {
            return .null
        }
        if typeID == CFStringGetTypeID(), let value = object as? String {
            return .string(value)
        }
        if typeID == CFArrayGetTypeID(), let value = object as? [Any] {
            return .array(try value.map {
                try fromFoundationObject(
                    $0,
                    depth: depth + 1,
                    maximumNestingDepth: maximumNestingDepth
                )
            })
        }
        if typeID == CFDictionaryGetTypeID(),
           let value = object as? [String: Any]
        {
            var result: [String: JSONValue] = [:]
            result.reserveCapacity(value.count)
            for (key, child) in value {
                result[key] = try fromFoundationObject(
                    child,
                    depth: depth + 1,
                    maximumNestingDepth: maximumNestingDepth
                )
            }
            return .object(result)
        }
        if typeID == CFBooleanGetTypeID(), let value = object as? NSNumber {
            return .bool(value.boolValue)
        }
        if typeID == CFNumberGetTypeID(), let value = object as? NSNumber {
            if let integer = value as? Int {
                return .integer(integer)
            }
            return .number(value.doubleValue)
        }
        throw JSONValueDecodingError.unsupportedFoundationValue
    }
}

public enum JSONValueEncodingError: Error, Sendable, Equatable {
    case invalidUTF8
}

enum JSONValueDecodingError: Error, Sendable, Equatable {
    case limitExceeded
    case unsupportedFoundationValue
}

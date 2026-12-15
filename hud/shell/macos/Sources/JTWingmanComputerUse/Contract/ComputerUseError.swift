import Foundation

public enum ComputerUseError: Error, LocalizedError, CustomStringConvertible, Sendable {
    case unsupportedTool(String)
    case invalidArguments(String)
    case appNotFound(String)
    case permissionDenied(String)
    case stateUnavailable(String)

    public var errorDescription: String? {
        description
    }

    public var description: String {
        switch self {
        case .unsupportedTool(let name):
            let supportedTools = ToolDefinitions.all.map(\.name).joined(separator: ", ")
            return "Unsupported tool `\(name)`. Use one of: \(supportedTools)."
        case .invalidArguments(let message):
            return message
        case .appNotFound(let app):
            return "App `\(app)` was not found or did not become available. Call `list_apps` to see available app names and bundle identifiers."
        case .permissionDenied(let message):
            return message
        case .stateUnavailable(let message):
            return message
        }
    }

    var toolResultIsError: Bool {
        true
    }
}

extension ComputerUseError {
    static func missingArgument(_ name: String) -> ComputerUseError {
        .invalidArguments("Missing required argument `\(name)`. Provide it according to the tool schema.")
    }
}

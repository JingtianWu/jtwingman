import Foundation

public enum DesktopToolValidationError: Error, Sendable, Equatable {
    case unknownTool(String)
    case invalidJSON
    case argumentsMustBeObject
    case undeclaredArguments([String])
    case missingArguments([String])
    case invalidArguments(tool: RootToolName)

    /// Controlled tool-contract guidance; never expose arbitrary decoder or executor errors.
    public var argumentCorrectionMessage: String {
        switch self {
        case .unknownTool:
            return "This tool is not available. No action was executed."
        case .invalidJSON, .argumentsMustBeObject:
            return "Arguments must be a valid JSON object matching the tool schema. No action was executed."
        case .undeclaredArguments, .missingArguments:
            return "Supply the required fields and remove undeclared fields according to the tool schema. No action was executed."
        case .invalidArguments(let tool):
            if tool == .browserAction {
                return "Invalid browser_action arguments. window_id targets an existing window and requires bundle_id; omit open_in or use open_tab. To create a window, omit window_id. No action was executed."
            }
            return "Arguments do not match the tool schema. Correct their types and allowed values. No action was executed."
        }
    }
}

/// Validates a call to a desktop tool.
public struct DesktopToolCallValidator: Sendable {
    private struct ArgumentShapeError: Error {}

    public init() {}

    public func validate(
        name rawName: String,
        arguments: String
    ) throws -> DesktopToolRequest {
        guard let name = RootToolName(rawValue: rawName) else {
            throw DesktopToolValidationError.unknownTool(rawName)
        }
        let json: JSONValue
        do {
            json = try JSONValue.decodedRealtimeJSON(from: Data(arguments.utf8))
        } catch {
            throw DesktopToolValidationError.invalidJSON
        }
        guard let object = json.objectValue else {
            throw DesktopToolValidationError.argumentsMustBeObject
        }

        do {
            switch name {
            case .openApp:
                try requireKeys(object, required: ["bundle_id"], allowed: ["bundle_id"])
                return .openApp(OpenAppArguments(
                    bundleID: try requiredString(object, key: "bundle_id")
                ))
            case .closeWindow:
                try requireKeys(object, required: ["bundle_id"], allowed: ["bundle_id"])
                return .closeWindow(CloseWindowArguments(
                    bundleID: try requiredString(object, key: "bundle_id")
                ))
            case .browserAction:
                try requireKeys(
                    object,
                    required: BrowserActionContract.requiredParameterNames,
                    allowed: BrowserActionContract.parameterNames
                )
                return .browserAction(try BrowserActionContract.decode(object))
            case .openFile:
                try requireKeys(object, required: ["path"], allowed: ["path"])
                return .openFile(OpenFileArguments(
                    path: try requiredString(object, key: "path")
                ))
            case .findFiles:
                try requireKeys(object, required: [], allowed: Self.findFilesArgumentNames)
                return .findFiles(try JSONDecoder().decode(
                    FileSearchArguments.self,
                    from: Data(arguments.utf8)
                ))
            case .mediaControl:
                try requireKeys(object, required: ["action"], allowed: MediaControlArguments.argumentNames)
                return .mediaControl(try JSONDecoder().decode(
                    MediaControlArguments.self,
                    from: Data(arguments.utf8)
                ))
            case .reminders:
                try requireKeys(object, required: ["action"], allowed: RemindersArguments.argumentNames)
                return .reminders(try JSONDecoder().decode(
                    RemindersArguments.self,
                    from: Data(arguments.utf8)
                ))
            case .notes:
                try requireKeys(object, required: ["action"], allowed: NotesArguments.argumentNames)
                return .notes(try JSONDecoder().decode(
                    NotesArguments.self,
                    from: Data(arguments.utf8)
                ))
            case .lookAtScreen:
                try requireKeys(object, required: [], allowed: ["question"])
                return .lookAtScreen(LookAtScreenArguments(
                    question: try optionalQuestion(object["question"])
                ))
            }
        } catch let error as DesktopToolValidationError {
            throw error
        } catch {
            throw DesktopToolValidationError.invalidArguments(tool: name)
        }
    }

    private static let findFilesArgumentNames: Set<String> = [
        "name", "content", "kind", "date_field", "after", "before", "folder", "limit",
    ]

    private func requireKeys(
        _ object: [String: JSONValue],
        required: Set<String>,
        allowed: Set<String>
    ) throws {
        let keys = Set(object.keys)
        let undeclared = keys.subtracting(allowed).sorted()
        guard undeclared.isEmpty else {
            throw DesktopToolValidationError.undeclaredArguments(undeclared)
        }
        let missing = required.subtracting(keys).sorted()
        guard missing.isEmpty else {
            throw DesktopToolValidationError.missingArguments(missing)
        }
    }

    /// A question, when given, is text of 1 to 4096 characters.
    private func optionalQuestion(_ value: JSONValue?) throws -> String? {
        guard let value else { return nil }
        guard case .string(let question) = value,
              (1...LookAtScreenArguments.maximumQuestionLength).contains(question.count)
        else {
            throw ArgumentShapeError()
        }
        return question
    }

    private func requiredString(
        _ object: [String: JSONValue],
        key: String
    ) throws -> String {
        guard case .string(let value)? = object[key] else {
            throw ArgumentShapeError()
        }
        return value
    }
}

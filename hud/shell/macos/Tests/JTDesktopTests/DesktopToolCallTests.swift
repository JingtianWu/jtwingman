import Foundation
import Testing
@testable import JTDesktop

/// Validating calls to the desktop tools.
struct DesktopToolCallTests {
    @Test func browserActionAcceptsOnlyExactActionSpecificShapes() throws {
        let validator = DesktopToolCallValidator()
        let valid: [(String, BrowserActionArguments)] = [
            (
                #"{"action":"open_private_window","open_in":"open_private_window","bundle_id":"com.apple.Safari"}"#,
                .command(BrowserCommandArguments(
                    command: .newPrivateWindow,
                    bundleID: "com.apple.Safari"
                ))
            ),
            (
                #"{"action":"open_tab","open_in":"open_tab","bundle_id":"com.apple.Safari","window_id":44}"#,
                .command(BrowserCommandArguments(
                    command: .newTab,
                    bundleID: "com.apple.Safari",
                    windowID: 44
                ))
            ),
            (
                #"{"action":"open_url","url":"https://example.com"}"#,
                .openURL(OpenURLArguments(url: "https://example.com"))
            ),
            (
                #"{"action":"open_url","url":"https://example.com","bundle_id":"com.apple.Safari"}"#,
                .openURL(OpenURLArguments(
                    url: "https://example.com",
                    bundleID: "com.apple.Safari"
                ))
            ),
            (
                #"{"action":"open_web_search","query":"swift actors"}"#,
                .openWebSearch(SearchWebArguments(query: "swift actors"))
            ),
            (
                #"{"action":"open_web_search","query":"swift actors","bundle_id":"com.apple.Safari"}"#,
                .openWebSearch(SearchWebArguments(
                    query: "swift actors",
                    bundleID: "com.apple.Safari"
                ))
            ),
            (
                #"{"action":"open_url","url":"https://example.com","open_in":"open_private_window"}"#,
                .openURL(OpenURLArguments(
                    url: "https://example.com",
                    openIn: .newPrivateWindow
                ))
            ),
            (
                #"{"action":"open_web_search","query":"swift actors","open_in":"open_window","bundle_id":"com.apple.Safari"}"#,
                .openWebSearch(SearchWebArguments(
                    query: "swift actors",
                    bundleID: "com.apple.Safari",
                    openIn: .newWindow
                ))
            ),
            (
                #"{"action":"open_url","url":"https://example.com/private","bundle_id":"com.apple.Safari","window_id":42}"#,
                .openURL(OpenURLArguments(
                    url: "https://example.com/private",
                    bundleID: "com.apple.Safari",
                    windowID: 42
                ))
            ),
            (
                #"{"action":"open_web_search","query":"swift actors","bundle_id":"com.apple.Safari","window_id":43}"#,
                .openWebSearch(SearchWebArguments(
                    query: "swift actors",
                    bundleID: "com.apple.Safari",
                    windowID: 43
                ))
            ),
            (
                #"{"action":"open_url","url":"https://example.com","open_in":"open_tab","bundle_id":"com.apple.Safari","window_id":44}"#,
                .openURL(OpenURLArguments(
                    url: "https://example.com",
                    bundleID: "com.apple.Safari",
                    windowID: 44,
                    openIn: .newTab
                ))
            ),
        ]
        let commandValid = BrowserCommand.allCases.flatMap { command in
            [
                (
                    #"{"action":"\#(command.rawValue)"}"#,
                    BrowserActionArguments.command(BrowserCommandArguments(
                        command: command
                    ))
                ),
                (
                    #"{"action":"\#(command.rawValue)","bundle_id":"com.apple.Safari"}"#,
                    BrowserActionArguments.command(BrowserCommandArguments(
                        command: command,
                        bundleID: "com.apple.Safari"
                    ))
                ),
            ]
        }

        for (arguments, expected) in valid + commandValid {
            let call = try validator.validate(name: "browser_action", arguments: arguments)
            #expect(call == .browserAction(expected))
        }

        for command in [
            BrowserCommand.newTab, .closeTab, .back, .forward, .reload,
        ] {
            let arguments = #"{"action":"\#(command.rawValue)","bundle_id":"com.apple.Safari","window_id":44}"#
            let call = try validator.validate(name: "browser_action", arguments: arguments)
            #expect(call == .browserAction(.command(
                BrowserCommandArguments(
                    command: command,
                    bundleID: "com.apple.Safari",
                    windowID: 44
                )
            )))
        }

        for arguments in [
            #"{"action":"unknown","url":"https://example.com"}"#,
            #"{"action":"open_url"}"#,
            #"{"action":"open_url","query":"example"}"#,
            #"{"action":"open_url","url":"https://example.com","query":"example"}"#,
            #"{"action":"open_url","url":7}"#,
            #"{"action":"open_url","url":"https://example.com","bundle_id":null}"#,
            #"{"action":"open_web_search"}"#,
            #"{"action":"open_web_search","url":"https://example.com"}"#,
            #"{"action":"open_web_search","query":"example","url":"https://example.com"}"#,
            #"{"action":"open_web_search","query":7}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":null}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":7}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":true}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":"current_tab"}"#,
            #"{"action":"reload","open_in":"open_tab"}"#,
            #"{"action":"open_tab","open_in":"open_window","bundle_id":"com.apple.Safari"}"#,
            #"{"action":"open_private_window","open_in":"open_window","bundle_id":"com.apple.Safari"}"#,
            #"{"action":"reload","url":"https://example.com"}"#,
            #"{"action":"reload","query":"example"}"#,
            #"{"action":"reload","bundle_id":null}"#,
            #"{"action":"reload","bundle_id":7}"#,
            #"{"action":"reload","window_id":42}"#,
            #"{"action":"reload","bundle_id":"com.apple.Safari","window_id":0}"#,
            #"{"action":"reload","bundle_id":"com.apple.Safari","window_id":4294967296}"#,
            #"{"action":"open_window","bundle_id":"com.apple.Safari","window_id":42}"#,
            #"{"action":"open_window","open_in":"open_window","bundle_id":"com.apple.Safari","window_id":42}"#,
            #"{"action":"open_private_window","bundle_id":"com.apple.Safari","window_id":42}"#,
            #"{"action":"open_url","url":"https://example.com","window_id":42}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":"open_window","bundle_id":"com.apple.Safari","window_id":42}"#,
            #"{"action":"open_web_search","query":"swift","open_in":"open_private_window","bundle_id":"com.apple.Safari","window_id":42}"#,
            #"{"action":"new_private_window"}"#,
            #"{"action":"open_url","url":"https://example.com","open_in":"new_private_window"}"#,
        ] {
            #expect(throws: DesktopToolValidationError.invalidArguments(
                tool: .browserAction
            )) {
                try validator.validate(name: "browser_action", arguments: arguments)
            }
        }

        #expect(throws: DesktopToolValidationError.missingArguments([
            "action"
        ])) {
            try validator.validate(name: "browser_action", arguments: #"{"url":"https://example.com"}"#)
        }
        #expect(throws: DesktopToolValidationError.undeclaredArguments([
            "extra"
        ])) {
            try validator.validate(name: "browser_action", arguments: #"{"action":"open_url","url":"https://example.com","extra":true}"#)
        }
        #expect(throws: DesktopToolValidationError.undeclaredArguments([
            "extra"
        ])) {
            try validator.validate(name: "browser_action", arguments: #"{"action":"reload","extra":true}"#)
        }
    }

    @Test func rejectsUnknownToolsMalformedJSONAndNonObjects() {
        let validator = DesktopToolCallValidator()
        for name in [
            "shell", "open_url", "open_web_search", "guide", "operate_app",
            "pursue_goal", "manage_task",
        ] {
            #expect(throws: DesktopToolValidationError.unknownTool(name)) {
                try validator.validate(name: name, arguments: "{}")
            }
        }
        #expect(throws: DesktopToolValidationError.invalidJSON) {
            try validator.validate(name: "open_app", arguments: "not-json")
        }
        #expect(
            throws: DesktopToolValidationError.argumentsMustBeObject
        ) {
            try validator.validate(name: "open_app", arguments: #"["completed"]"#)
        }
    }

    @Test func rejectsUndeclaredMissingTypedAndClosedEnumValues() {
        let validator = DesktopToolCallValidator()
        #expect(throws: DesktopToolValidationError.undeclaredArguments([
            "extra"
        ])) {
            try validator.validate(name: "open_app", arguments: #"{"bundle_id":"com.apple.Notes","extra":true}"#)
        }
        #expect(throws: DesktopToolValidationError.missingArguments([
            "bundle_id"
        ])) {
            try validator.validate(name: "close_window", arguments: "{}")
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(
            tool: .openApp
        )) {
            try validator.validate(name: "open_app", arguments: #"{"bundle_id":7}"#)
        }
        #expect(throws: DesktopToolValidationError.missingArguments([
            "path"
        ])) {
            try validator.validate(name: "open_file", arguments: "{}")
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(
            tool: .openFile
        )) {
            try validator.validate(name: "open_file", arguments: #"{"path":7}"#)
        }
    }

    @Test func validatesEveryDeclaredArgumentShape() throws {
        let validator = DesktopToolCallValidator()
        #expect(try validator.validate(name: "open_app", arguments: #"{"bundle_id":"com.apple.Notes"}"#)
            == .openApp(OpenAppArguments(bundleID: "com.apple.Notes")))
        #expect(try validator.validate(name: "close_window", arguments: #"{"bundle_id":"com.apple.Notes"}"#)
            == .closeWindow(CloseWindowArguments(bundleID: "com.apple.Notes")))
        #expect(try validator.validate(name: "browser_action", arguments: #"{"action":"open_url","url":"https://example.com"}"#)
            == .browserAction(.openURL(OpenURLArguments(url: "https://example.com"))))
        #expect(try validator.validate(name: "open_file", arguments: #"{"path":"~/notes.txt"}"#)
            == .openFile(OpenFileArguments(path: "~/notes.txt")))
        #expect(try validator.validate(
            name: "find_files",
            arguments: #"{"name":"budget","content":"launch","kind":"spreadsheet","date_field":"opened","after":"2026-10-01","before":"2026-10-20","folder":"~/Documents","limit":5}"#
        ) == .findFiles(FileSearchArguments(
            name: "budget",
            content: "launch",
            kind: .spreadsheet,
            dateField: .opened,
            after: "2026-10-01",
            before: "2026-10-20",
            folder: "~/Documents",
            limit: 5
        )))
        #expect(try validator.validate(name: "find_files", arguments: "{}")
            == .findFiles(FileSearchArguments()))
    }

    /// `find_files` takes its arguments only: a raw Spotlight query is refused, as are kinds and
    /// dates it does not know.
    @Test func findFilesTakesNoQueryText() {
        let validator = DesktopToolCallValidator()
        #expect(throws: DesktopToolValidationError.undeclaredArguments(["query"])) {
            try validator.validate(name: "find_files", arguments: #"{"query":"kMDItemFSName == \"*\""}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .findFiles)) {
            try validator.validate(name: "find_files", arguments: #"{"kind":"everything"}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .findFiles)) {
            try validator.validate(name: "find_files", arguments: #"{"date_field":"accessed"}"#)
        }
        #expect(throws: DesktopToolValidationError.invalidArguments(tool: .findFiles)) {
            try validator.validate(name: "find_files", arguments: #"{"limit":"all"}"#)
        }
    }

    @Test func correctionsNameNoOtherToolAndRunNothing() {
        let errors: [DesktopToolValidationError] = [
            .unknownTool("guide"), .invalidJSON, .argumentsMustBeObject,
            .undeclaredArguments(["extra"]), .missingArguments(["path"]),
            .invalidArguments(tool: .openApp), .invalidArguments(tool: .browserAction),
        ]
        for error in errors {
            #expect(error.argumentCorrectionMessage.hasSuffix("No action was executed."))
        }
    }
}

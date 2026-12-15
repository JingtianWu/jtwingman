import Foundation
import Testing
@testable import JTDesktop

struct ContractCatalogTests {
    @Test func browserActionSchemaDeclaresSupportedInputs() throws {
        let schema = BrowserActionArguments.jsonSchema
        let properties = try #require(schema["properties"]?.objectValue)

        #expect(schema["type"] == .string("object"))
        #expect(Set(properties.keys) == [
            "action", "url", "query", "open_in", "bundle_id", "window_id",
        ])
        #expect(schema["required"] == .array([.string("action")]))
        #expect(schema["additionalProperties"] == .bool(false))
        #expect(properties["action"]?["enum"]?.arrayValue?
            .compactMap(\.stringValue) == [
                "open_url", "open_web_search", "open_tab", "open_window",
                "open_private_window", "close_tab", "back", "forward",
                "reload",
            ])
        #expect(properties["open_in"]?["enum"]?.arrayValue?
            .compactMap(\.stringValue) == [
                "open_tab", "open_window", "open_private_window",
            ])
        #expect(properties["url"]?["type"] == .string("string"))
        #expect(properties["query"]?["type"] == .string("string"))
        #expect(properties["bundle_id"]?["type"] == .string("string"))
        #expect(properties["window_id"]?["type"] == .string("integer"))
        #expect(properties["window_id"]?["minimum"] == .integer(1))
        #expect(properties["window_id"]?["maximum"] ==
            .integer(Int(UInt32.max)))
    }

    @Test func rootToolCatalogMatchesDeclaredContracts() {
        let expected: [(RootToolName, JSONValue)] = [
            (.openApp, OpenAppArguments.jsonSchema),
            (.closeWindow, CloseWindowArguments.jsonSchema),
            (.browserAction, BrowserActionArguments.jsonSchema),
            (.openFile, OpenFileArguments.jsonSchema),
            (.findFiles, FileSearchArguments.jsonSchema),
            (.mediaControl, MediaControlArguments.jsonSchema),
            (.reminders, RemindersArguments.jsonSchema),
            (.notes, NotesArguments.jsonSchema),
            (.lookAtScreen, LookAtScreenArguments.jsonSchema),
        ]

        #expect(RootToolCatalog.all.count == expected.count)
        for (tool, contract) in zip(RootToolCatalog.all, expected) {
            #expect(tool.type == "function")
            #expect(tool.name == contract.0.rawValue)
            #expect(tool.parameters == contract.1)
            #expect(!tool.description.isEmpty)
        }
    }

    /// JT's backend offers the tools from `codex-rs/ext/desktop/src/tools.json`, which must be
    /// what `jt-desktop tools` prints.
    @Test func theBackendsCopyOfTheCatalogIsCurrent() throws {
        let fixture = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../../../../../codex-rs/ext/desktop/src/tools.json")
            .standardizedFileURL
        let copy = try String(contentsOf: fixture, encoding: .utf8)
        #expect(copy == (try DesktopServer.toolsJSON()))
    }

    @Test func onlyBrowserActionAdvertisesURLSearchAndExactWindowSelection() {
        let rootTools = Dictionary(uniqueKeysWithValues:
            RootToolCatalog.all.map { ($0.name, $0.parameters) }
        )

        #expect(rootTools["open_url"] == nil)
        #expect(rootTools["open_web_search"] == nil)
        #expect(rootTools[RootToolName.browserAction.rawValue]?
            .objectValue?["properties"]?.objectValue?["window_id"] != nil)
        #expect(rootTools[RootToolName.browserAction.rawValue]?
            .objectValue?["properties"]?.objectValue?["open_in"] != nil)
    }
}

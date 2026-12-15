import AppKit
import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeDirectToolHandlerTests {
    @Test func browserRecognitionUsesDeclaredBrowserCapabilities() {
        #expect(RealtimeBrowserApplicationCapability.recognizes(
            bundleIdentifier: "com.apple.Safari",
            infoDictionary: nil
        ))

        let genericBrowserMetadata: [String: Any] = [
            "NSUserActivityTypes": ["NSUserActivityTypeBrowsingWeb"],
            "CFBundleDocumentTypes": [[
                "CFBundleTypeRole": "Viewer",
                "CFBundleTypeMIMETypes": ["text/html"],
            ]],
        ]
        #expect(RealtimeBrowserApplicationCapability.recognizes(
            bundleIdentifier: "org.example.GenericBrowser",
            infoDictionary: genericBrowserMetadata
        ))

        let webHandlerMetadata: [String: Any] = [
            "NSUserActivityTypes": ["NSUserActivityTypeBrowsingWeb"],
            "UTExportedTypeDeclarations": [[
                "UTTypeIdentifier": "public.html",
            ]],
            "CFBundleDocumentTypes": [[
                "CFBundleTypeRole": "Viewer",
                "LSItemContentTypes": ["public.folder"],
            ]],
        ]
        #expect(!RealtimeBrowserApplicationCapability.recognizes(
            bundleIdentifier: "org.example.WebHandler",
            infoDictionary: webHandlerMetadata
        ))

        #expect(!RealtimeBrowserApplicationCapability.recognizes(
            bundleIdentifier: "org.example.HTMLViewer",
            infoDictionary: [
                "CFBundleDocumentTypes": [[
                    "CFBundleTypeRole": "Viewer",
                    "LSItemContentTypes": ["public.html"],
                ]],
            ]
        ))
    }

    @Test func normalizesOnlyMissingWebSchemesAndRejectsUnsafeForms()
        throws
    {
        let normalized = try RealtimeWebURLNormalizer.normalizedURL(
            from: "  example.com/path?q=one#result  "
        )
        #expect(
            normalized.absoluteString
                == "https://example.com/path?q=one#result"
        )

        for value in [
            "example.com:8080/path",
            "localhost:3000/path",
            "127.0.0.1:3000/path",
            "[::1]:3000/path",
        ] {
            #expect(
                try RealtimeWebURLNormalizer.normalizedURL(from: value)
                    .absoluteString == "https://\(value)"
            )
        }

        let explicit = try RealtimeWebURLNormalizer.normalizedURL(
            from: "http://example.com:8080/a?b=c#d"
        )
        #expect(
            explicit.absoluteString
                == "http://example.com:8080/a?b=c#d"
        )

        let invalidValues = [
            "",
            "   ",
            "file:///tmp/example",
            "notes://new",
            "https:///missing-host",
            "https://user@example.com",
            "https://user:password@example.com",
            "https://exa mple.com",
            "https://example.com/\u{0000}",
            "https://example.com/%",
            "https://example.com/%ZZ",
            "https://example.com/{value}",
            "http://f:b/c",
            "http://f:fifty-two/c",
            "http://2001::1",
            "http://foo:-80/",
            "http://@:www.example.com",
        ]
        for value in invalidValues {
            do {
                _ = try RealtimeWebURLNormalizer.normalizedURL(from: value)
                Issue.record("Expected invalid URL rejection for \(value.debugDescription)")
            } catch let error as RealtimeDirectHandlerError {
                #expect(error == .invalidURL)
            } catch {
                Issue.record("Unexpected error for \(value.debugDescription): \(error)")
            }
        }
    }

    @Test func rejectsBrowserInvalidWebHostsAndPorts() {
        let invalidValues = [
            "https://example.com:65536/path",
            "https://example.com:999999999999999999999/path",
            "https://example.com%2Fevil.example/path",
            "https://example.com%5Cevil.example/path",
            "https://example.com%3A443/path",
            "https://%00example.com/path",
            "https://%EF%BF%BD.example/path",
            "https://a%E2%80%8D.example/path",
            "https://[v1.test]/path",
            "https://[fe80::1%25lo0]/path",
            "https://[1:2:3]/path",
            "https://[1::1::1]/path",
            "https://[1:2:3:4:5:6:7:8:9]/path",
            "https://[ffff::127.00.0.1]/path",
            "https://256.256.256.256/path",
            "https://1.2.3.999/path",
            "https://999.1/path",
            "https://09.0.0.1/path",
            "https://1.2.3.4.5/path",
            "https://test.42/path",
            "http://％４１.com",
            "http://%ef%bc%85%ef%bc%94%ef%bc%91.com",
            "http://％００.com",
            "http://%ef%bc%85%ef%bc%90%ef%bc%90.com",
            "http://foo.0XFfFfFfFfFfFfFfFfFfAcE123",
        ]

        for value in invalidValues {
            do {
                _ = try RealtimeWebURLNormalizer.normalizedURL(from: value)
                Issue.record(
                    "Expected browser-invalid URL rejection for \(value)."
                )
            } catch let error as RealtimeDirectHandlerError {
                #expect(error == .invalidURL)
            } catch {
                Issue.record("Unexpected error for \(value): \(error)")
            }
        }
    }

    @Test func preservesValidBrowserWebURLForms() throws {
        let expectedURLs = [
            "https://example.com:65535/%41":
                "https://example.com:65535/%41",
            "https://example.com:0/path":
                "https://example.com:0/path",
            "https://example.com:/path":
                "https://example.com:/path",
            "https://%65xample.com/path":
                "https://%65xample.com/path",
            "https://caf%C3%A9.example/path":
                "https://caf%C3%A9.example/path",
            "https://例え.テスト/path":
                "https://xn--r8jz45g.xn--zckzah/path",
            "https://[::1]/path":
                "https://[::1]/path",
            "https://[::ffff:192.168.0.1]/path":
                "https://[::ffff:192.168.0.1]/path",
            "https://127.1/path":
                "https://127.1/path",
            "https://0x7f.1/path":
                "https://0x7f.1/path",
            "https://2130706433/path":
                "https://2130706433/path",
            "https://①.②.③.④/path":
                "https://1.2.3.4/path",
            "https://example.com./path":
                "https://example.com./path",
        ]

        for (value, expected) in expectedURLs {
            #expect(
                try RealtimeWebURLNormalizer.normalizedURL(from: value)
                    .absoluteString == expected
            )
        }
    }

    @Test func openURLRejectsInvalidDestinationsBeforeWorkspaceAccess() async {
        let workspace = RecordingWebWorkspace(
            defaultApplication: resolvedApplication(
                name: "Browser",
                bundleID: "com.google.Chrome.TestBrowser"
            )
        )
        let handler = SystemRealtimeOpenURLHandler(workspace: workspace)

        for value in [
            "https://example.com%2Fevil.example/path",
            "https://example.com:99999/path",
        ] {
            do {
                _ = try await handler.openURL(
                    OpenURLArguments(url: value),
                    application: nil
                )
                Issue.record("Expected invalid destination rejection.")
            } catch let error as RealtimeDirectHandlerError {
                #expect(error == .invalidURL)
            } catch {
                Issue.record("Unexpected error: \(error)")
            }
        }
        #expect(await workspace.events().isEmpty)
    }

    @Test func workspaceOpenContinuationHandlesCancellationAndLateCallbacks()
        async throws
    {
        let bridge = NSWorkspaceOpenContinuation()
        let installed = DirectHandlerSignal()
        let task = Task {
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation {
                    (continuation: CheckedContinuation<Void, any Error>) in
                    #expect(bridge.install(continuation))
                    Task { await installed.signal() }
                }
            } onCancel: {
                bridge.cancel()
            }
        }
        await installed.wait()
        let cancellationStartedAt = ContinuousClock.now
        task.cancel()
        do {
            try await task.value
            Issue.record("Expected bridge cancellation.")
        } catch is CancellationError {}
        #expect(
            ContinuousClock.now - cancellationStartedAt
                < .milliseconds(100)
        )

        bridge.complete(error: nil)

        let cancelledBeforeInstall = NSWorkspaceOpenContinuation()
        cancelledBeforeInstall.cancel()
        do {
            try await withCheckedThrowingContinuation {
                (continuation: CheckedContinuation<Void, any Error>) in
                #expect(!cancelledBeforeInstall.install(continuation))
            }
            Issue.record("Expected cancellation before installation.")
        } catch is CancellationError {}

        let completed = NSWorkspaceOpenContinuation()
        let completionInstalled = DirectHandlerSignal()
        let completionTask = Task {
            try await withCheckedThrowingContinuation {
                (continuation: CheckedContinuation<Void, any Error>) in
                #expect(completed.install(continuation))
                Task { await completionInstalled.signal() }
            }
        }
        await completionInstalled.wait()
        completed.complete(error: nil)
        try await completionTask.value
        completed.cancel()

        let rejected = NSWorkspaceOpenContinuation()
        let rejectionInstalled = DirectHandlerSignal()
        let rejectionTask = Task {
            try await withCheckedThrowingContinuation {
                (continuation: CheckedContinuation<Void, any Error>) in
                #expect(rejected.install(continuation))
                Task { await rejectionInstalled.signal() }
            }
        }
        await rejectionInstalled.wait()
        rejected.complete(error: CocoaError(.fileReadUnknown))
        do {
            try await rejectionTask.value
            Issue.record("Expected AppKit error mapping.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .openRejected)
        } catch {
            Issue.record("Unexpected bridge error: \(error)")
        }
    }

    @Test func workspaceOpenContinuationSerializesCompletionCancellationRaces()
        async
    {
        for _ in 0..<2_000 {
            let bridge = NSWorkspaceOpenContinuation()
            let installed = DirectHandlerSignal()
            let task = Task {
                try await withCheckedThrowingContinuation {
                    (continuation: CheckedContinuation<Void, any Error>) in
                    #expect(bridge.install(continuation))
                    Task { await installed.signal() }
                }
            }
            await installed.wait()
            await withTaskGroup(of: Void.self) { group in
                group.addTask { bridge.cancel() }
                group.addTask { bridge.complete(error: nil) }
            }
            do {
                try await task.value
            } catch is CancellationError {
            } catch {
                Issue.record("Unexpected bridge error: \(error)")
            }
        }
    }

    @Test func openAppUsesTheHostResolvedCanonicalBundleIdentifier()
        async throws
    {
        let foreground = RecordingForegroundService()
        let handler = SystemRealtimeOpenAppHandler(
            foregroundService: foreground
        )
        let notes = resolvedApplication(
            name: "Notes",
            bundleID: "com.apple.Notes"
        )

        let result = try await handler.openApp(
            OpenAppArguments(bundleID: "COM.APPLE.NOTES"),
            application: notes
        )
        #expect(result == OpenAppResult(
            state: .completed,
            message: "Opened Notes."
        ))
        #expect(await foreground.requestedBundleIDs() == [
            "com.apple.Notes",
        ])
    }

    @Test func openAppRejectsMismatchedHostContextBeforeLaunching() async {
        let foreground = RecordingForegroundService()
        let handler = SystemRealtimeOpenAppHandler(
            foregroundService: foreground
        )
        do {
            _ = try await handler.openApp(
                OpenAppArguments(bundleID: "com.apple.Safari"),
                application: resolvedApplication(
                    name: "Notes",
                    bundleID: "com.apple.Notes"
                )
            )
            Issue.record("Expected application-context rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .invalidApplicationContext)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
        #expect(await foreground.requestedBundleIDs().isEmpty)
    }

    @Test func closeWindowUsesTheCanonicalBundleIdentifierAndStableResults()
        async throws
    {
        let notes = resolvedApplication(
            name: "Notes",
            bundleID: "com.apple.Notes"
        )

        let closedService = RecordingWindowCloseService(
            disposition: .closed
        )
        let closed = try await SystemRealtimeCloseWindowHandler(
            closeService: closedService
        ).closeWindow(
            CloseWindowArguments(bundleID: "COM.APPLE.NOTES"),
            application: notes
        )
        #expect(closed == CloseWindowResult(
            state: .completed,
            message: "Closed a window in Notes."
        ))
        #expect(await closedService.requestedBundleIDs() == [
            "com.apple.Notes",
        ])

        let noWindowService = RecordingWindowCloseService(
            disposition: .noOpenWindow
        )
        let noWindow = try await SystemRealtimeCloseWindowHandler(
            closeService: noWindowService
        ).closeWindow(
            CloseWindowArguments(bundleID: notes.entry.bundleID),
            application: notes
        )
        #expect(noWindow == CloseWindowResult(
            state: .completed,
            message: "Notes has no open window to close."
        ))
    }

    @Test func closeWindowRejectsMismatchedHostContextBeforeServiceUse()
        async
    {
        let service = RecordingWindowCloseService(disposition: .closed)
        do {
            _ = try await SystemRealtimeCloseWindowHandler(
                closeService: service
            ).closeWindow(
                CloseWindowArguments(bundleID: "com.apple.Safari"),
                application: resolvedApplication(
                    name: "Notes",
                    bundleID: "com.apple.Notes"
                )
            )
            Issue.record("Expected application-context rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .invalidApplicationContext)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
        #expect(await service.requestedBundleIDs().isEmpty)
    }

    @Test func cancelledHandlersStopBeforeTheirFirstExternalSideEffect()
        async throws
    {
        let browserApp = resolvedApplication(
            name: "Browser",
            bundleID: "com.google.Chrome.TestBrowser"
        )

        let openAppGate = DirectHandlerCancellationGate()
        let foreground = RecordingForegroundService()
        let openAppTask = Task {
            await openAppGate.pause()
            return try await SystemRealtimeOpenAppHandler(
                foregroundService: foreground
            ).openApp(
                OpenAppArguments(bundleID: browserApp.entry.bundleID),
                application: browserApp
            )
        }
        await openAppGate.waitUntilPaused()
        openAppTask.cancel()
        await openAppGate.release()
        do {
            _ = try await openAppTask.value
            Issue.record("Expected open_app cancellation.")
        } catch is CancellationError {}
        #expect(await foreground.requestedBundleIDs().isEmpty)

        let closeWindowGate = DirectHandlerCancellationGate()
        let closeService = RecordingWindowCloseService(disposition: .closed)
        let closeWindowTask = Task {
            await closeWindowGate.pause()
            return try await SystemRealtimeCloseWindowHandler(
                closeService: closeService
            ).closeWindow(
                CloseWindowArguments(bundleID: browserApp.entry.bundleID),
                application: browserApp
            )
        }
        await closeWindowGate.waitUntilPaused()
        closeWindowTask.cancel()
        await closeWindowGate.release()
        do {
            _ = try await closeWindowTask.value
            Issue.record("Expected close_window cancellation.")
        } catch is CancellationError {}
        #expect(await closeService.requestedBundleIDs().isEmpty)

        let openURLGate = DirectHandlerCancellationGate()
        let workspace = RecordingWebWorkspace(defaultApplication: browserApp)
        let openURLTask = Task {
            await openURLGate.pause()
            return try await SystemRealtimeOpenURLHandler(
                workspace: workspace
            ).openURL(
                OpenURLArguments(url: "https://example.com"),
                application: nil
            )
        }
        await openURLGate.waitUntilPaused()
        openURLTask.cancel()
        await openURLGate.release()
        do {
            _ = try await openURLTask.value
            Issue.record("Expected open_url cancellation.")
        } catch is CancellationError {}
        #expect(await workspace.events() == [
            .defaultApplication("https://example.com")
        ])

        let searchGate = DirectHandlerCancellationGate()
        let searchDispatcher = RecordingWebSearchDispatcher()
        let searchTask = Task {
            await searchGate.pause()
            return try await SystemRealtimeSearchWebHandler(
                workspace: RecordingWebWorkspace(defaultApplication: nil),
                dispatcher: searchDispatcher
            ).searchWeb(
                SearchWebArguments(
                    query: "safe query",
                    bundleID: browserApp.entry.bundleID
                ),
                application: browserApp
            )
        }
        await searchGate.waitUntilPaused()
        searchTask.cancel()
        await searchGate.release()
        do {
            _ = try await searchTask.value
            Issue.record("Expected open_web_search cancellation.")
        } catch is CancellationError {}
        #expect(await searchDispatcher.events().isEmpty)
    }

    @Test func openURLVerifiesTheDefaultHandlerThenUsesSystemPreference()
        async throws
    {
        let safari = resolvedApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let workspace = RecordingWebWorkspace(defaultApplication: safari)
        let handler = SystemRealtimeOpenURLHandler(workspace: workspace)

        let result = try await handler.openURL(
            OpenURLArguments(url: " example.com/docs "),
            application: nil
        )
        #expect(result.state == .completed)
        #expect(result.message == "Opened example.com in the default browser.")
        #expect(await workspace.events() == [
            .defaultApplication("https://example.com/docs"),
            .open(
                url: "https://example.com/docs",
                bundleID: nil
            ),
        ])
    }

    @Test func legacyURLAndSearchHandlersRejectExactWindowSelectors()
        async
    {
        let safari = resolvedApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let urlWorkspace = RecordingWebWorkspace(defaultApplication: safari)
        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await SystemRealtimeOpenURLHandler(
                workspace: urlWorkspace
            ).openURL(
                OpenURLArguments(
                    url: "https://example.com",
                    bundleID: safari.entry.bundleID,
                    windowID: 42
                ),
                application: safari
            )
        }
        #expect(await urlWorkspace.events().isEmpty)

        let searchWorkspace = RecordingWebWorkspace(
            defaultApplication: safari
        )
        let dispatcher = RecordingWebSearchDispatcher()
        await #expect(throws: RealtimeDirectHandlerError.self) {
            try await SystemRealtimeSearchWebHandler(
                workspace: searchWorkspace,
                dispatcher: dispatcher
            ).searchWeb(
                SearchWebArguments(
                    query: "swift actors",
                    bundleID: safari.entry.bundleID,
                    windowID: 42
                ),
                application: safari
            )
        }
        #expect(await searchWorkspace.events().isEmpty)
        #expect(await dispatcher.events().isEmpty)
    }

    @Test func openURLRequiresAnExplicitAppToBeARegisteredHandler()
        async throws
    {
        let safari = resolvedApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let workspace = RecordingWebWorkspace(
            defaultApplication: nil,
            canOpen: false
        )
        let handler = SystemRealtimeOpenURLHandler(workspace: workspace)

        do {
            _ = try await handler.openURL(
                OpenURLArguments(
                    url: "https://example.com",
                    bundleID: safari.entry.bundleID
                ),
                application: safari
            )
            Issue.record("Expected handler-capability rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .selectedApplicationCannotHandleURL)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }
        #expect(await workspace.events() == [
            .canOpen(
                url: "https://example.com",
                bundleID: "com.apple.Safari"
            ),
        ])
    }

    @Test func openURLKeepsGenericHandlersOutsideBrowserActionScope()
        async throws
    {
        let handlerApplication = resolvedApplication(
            name: "Web Handler",
            bundleID: "org.example.WebHandler"
        )
        let genericWorkspace = RecordingWebWorkspace(
            defaultApplication: nil
        )
        let genericHandler = SystemRealtimeOpenURLHandler(
            workspace: genericWorkspace
        )

        let result = try await genericHandler.openURL(
            OpenURLArguments(
                url: "https://example.com",
                bundleID: handlerApplication.entry.bundleID
            ),
            application: handlerApplication,
            applicationRequirement: .registeredHandler
        )
        #expect(result.state == .completed)

        let browserWorkspace = RecordingWebWorkspace(defaultApplication: nil)
        do {
            _ = try await SystemRealtimeOpenURLHandler(
                workspace: browserWorkspace
            ).openURL(
                OpenURLArguments(
                    url: "https://example.com",
                    bundleID: handlerApplication.entry.bundleID
                ),
                application: handlerApplication,
                applicationRequirement: .browser
            )
            Issue.record("Expected non-browser rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .selectedApplicationCannotHandleURL)
        }
        #expect(await browserWorkspace.events().isEmpty)

        let defaultWorkspace = RecordingWebWorkspace(
            defaultApplication: handlerApplication
        )
        do {
            _ = try await SystemRealtimeOpenURLHandler(
                workspace: defaultWorkspace
            ).openURL(
                OpenURLArguments(url: "https://example.com"),
                application: nil,
                applicationRequirement: .browser
            )
            Issue.record("Expected non-browser default rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .noDefaultWebHandler)
        }
        #expect(await defaultWorkspace.events() == [
            .defaultApplication("https://example.com"),
        ])
    }

    @Test func searchWebDispatchesTheExactQueryToTheSelectedBrowser()
        async throws
    {
        let safari = resolvedApplication(
            name: "Safari",
            bundleID: "com.apple.Safari"
        )
        let workspace = RecordingWebWorkspace(defaultApplication: nil)
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )
        let query = "  swift structured concurrency  "

        let result = try await handler.searchWeb(
            SearchWebArguments(
                query: query,
                bundleID: safari.entry.bundleID
            ),
            application: safari
        )
        #expect(result == SearchWebResult(
            state: .completed,
            message: "Submitted the web search in Safari."
        ))
        #expect(await workspace.events() == [
            .canOpen(
                url: "https://www.example.com/",
                bundleID: "com.apple.Safari"
            ),
        ])
        #expect(await dispatcher.events() == [
            .dispatch(query: query, bundleID: "com.apple.Safari"),
        ])
    }

    @Test func searchWebResolvesTheDefaultHTTPSBrowserWithoutOpeningAURL()
        async throws
    {
        let browserApp = resolvedApplication(
            name: "Default Browser",
            bundleID: "com.google.Chrome.TestBrowser"
        )
        let workspace = RecordingWebWorkspace(
            defaultApplication: browserApp
        )
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        _ = try await handler.searchWeb(
            SearchWebArguments(query: "weather tomorrow"),
            application: nil
        )
        #expect(await workspace.events() == [
            .defaultApplication("https://www.example.com/"),
        ])
        #expect(await dispatcher.events() == [
            .dispatch(
                query: "weather tomorrow",
                bundleID: "com.google.Chrome.TestBrowser"
            ),
        ])
    }

    @Test func searchWebFallsBackToHTTPForAnExplicitBrowser() async throws {
        let browserApp = resolvedApplication(
            name: "HTTP Browser",
            bundleID: "com.google.Chrome.HTTPBrowser"
        )
        let workspace = RecordingWebWorkspace(
            defaultApplications: [],
            canOpenResponses: [false, true]
        )
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        _ = try await handler.searchWeb(
            SearchWebArguments(
                query: "swift actors",
                bundleID: browserApp.entry.bundleID
            ),
            application: browserApp
        )

        #expect(await workspace.events() == [
            .canOpen(
                url: "https://www.example.com/",
                bundleID: "com.google.Chrome.HTTPBrowser"
            ),
            .canOpen(
                url: "http://www.example.com/",
                bundleID: "com.google.Chrome.HTTPBrowser"
            ),
        ])
        #expect(await dispatcher.events().count == 1)
    }

    @Test func searchWebFallsBackToTheDefaultHTTPBrowser() async throws {
        let browserApp = resolvedApplication(
            name: "HTTP Browser",
            bundleID: "com.google.Chrome.HTTPBrowser"
        )
        let webHandler = resolvedApplication(
            name: "Web Handler",
            bundleID: "org.example.WebHandler"
        )
        let workspace = RecordingWebWorkspace(
            defaultApplications: [webHandler, browserApp]
        )
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        _ = try await handler.searchWeb(
            SearchWebArguments(query: "swift actors"),
            application: nil
        )

        #expect(await workspace.events() == [
            .defaultApplication("https://www.example.com/"),
            .defaultApplication("http://www.example.com/"),
        ])
        #expect(await dispatcher.events().count == 1)
    }

    @Test func searchWebRejectsRegisteredWebHandlerThatIsNotBrowser()
        async
    {
        let browserApp = resolvedApplication(
            name: "Non-Web App",
            bundleID: "org.example.NonWebApp"
        )
        let workspace = RecordingWebWorkspace(
            defaultApplications: [],
            canOpenResponses: [true]
        )
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        do {
            _ = try await handler.searchWeb(
                SearchWebArguments(
                    query: "swift actors",
                    bundleID: browserApp.entry.bundleID
                ),
                application: browserApp
            )
            Issue.record("Expected non-browser rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .selectedApplicationCannotHandleURL)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await workspace.events().isEmpty)
        #expect(await dispatcher.events().isEmpty)
    }

    @Test func searchWebRejectsAnEmptyQueryBeforeResolution() async {
        let workspace = RecordingWebWorkspace(defaultApplication: nil)
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        do {
            _ = try await handler.searchWeb(
                SearchWebArguments(query: " \n\t "),
                application: nil
            )
            Issue.record("Expected an empty-query rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .emptySearchQuery)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await workspace.events().isEmpty)
        #expect(await dispatcher.events().isEmpty)
    }

    @Test func searchWebRejectsMismatchedApplicationContext() async {
        let browserApp = resolvedApplication(
            name: "Browser",
            bundleID: "com.google.Chrome.TestBrowser"
        )
        let workspace = RecordingWebWorkspace(defaultApplication: nil)
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        do {
            _ = try await handler.searchWeb(
                SearchWebArguments(
                    query: "swift actors",
                    bundleID: "org.example.OtherBrowser"
                ),
                application: browserApp
            )
            Issue.record("Expected an application-context rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .invalidApplicationContext)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await workspace.events().isEmpty)
        #expect(await dispatcher.events().isEmpty)
    }

    @Test func searchWebRejectsWhenNeitherWebAssociationResolves() async {
        let workspace = RecordingWebWorkspace(
            defaultApplications: [nil, nil]
        )
        let dispatcher = RecordingWebSearchDispatcher()
        let handler = SystemRealtimeSearchWebHandler(
            workspace: workspace,
            dispatcher: dispatcher
        )

        do {
            _ = try await handler.searchWeb(
                SearchWebArguments(query: "swift actors"),
                application: nil
            )
            Issue.record("Expected a missing-default-browser rejection.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .noDefaultWebHandler)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await workspace.events() == [
            .defaultApplication("https://www.example.com/"),
            .defaultApplication("http://www.example.com/"),
        ])
        #expect(await dispatcher.events().isEmpty)
    }

    @Test func searchWebPropagatesDispatcherFailure() async {
        let browserApp = resolvedApplication(
            name: "Browser",
            bundleID: "com.google.Chrome.TestBrowser"
        )
        let dispatcher = RecordingWebSearchDispatcher(fails: true)
        let handler = SystemRealtimeSearchWebHandler(
            workspace: RecordingWebWorkspace(defaultApplication: nil),
            dispatcher: dispatcher
        )

        do {
            _ = try await handler.searchWeb(
                SearchWebArguments(
                    query: "swift actors",
                    bundleID: browserApp.entry.bundleID
                ),
                application: browserApp
            )
            Issue.record("Expected dispatch failure.")
        } catch let error as RealtimeDirectHandlerError {
            #expect(error == .browserInteractionFailed)
        } catch {
            Issue.record("Unexpected error: \(error)")
        }

        #expect(await dispatcher.events() == [
            .dispatch(
                query: "swift actors",
                bundleID: "com.google.Chrome.TestBrowser"
            ),
        ])
    }
}

private func resolvedApplication(
    name: String,
    bundleID: String
) -> RealtimeResolvedApplication {
    RealtimeResolvedApplication(
        entry: AppCatalogEntry(name: name, bundleID: bundleID),
        applicationURL: URL(
            fileURLWithPath: "/Applications/\(name).app"
        )
    )
}

private actor RecordingForegroundService: AppForegroundServicing {
    private var bundleIDs: [String] = []

    func openOrActivate(
        bundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        bundleIDs.append(bundleIdentifier)
        return descriptor(
            bundleIdentifier: bundleIdentifier,
            pid: NSRunningApplication.current.processIdentifier
        )
    }

    func activate(
        processIdentifier: pid_t,
        expectedBundleIdentifier: String
    ) async throws -> RunningAppDescriptor {
        descriptor(
            bundleIdentifier: expectedBundleIdentifier,
            pid: processIdentifier
        )
    }

    private func descriptor(
        bundleIdentifier: String,
        pid: pid_t
    ) -> RunningAppDescriptor {
        let application = NSRunningApplication.current
        return RunningAppDescriptor(
            name: application.localizedName ?? "Tests",
            bundleIdentifier: bundleIdentifier,
            pid: pid,
            runningApplication: application
        )
    }

    func requestedBundleIDs() -> [String] {
        bundleIDs
    }
}

private actor RecordingWindowCloseService: AppWindowCloseServicing {
    private let disposition: AppWindowCloseDisposition
    private var bundleIDs: [String] = []

    init(disposition: AppWindowCloseDisposition) {
        self.disposition = disposition
    }

    func closeWindow(
        bundleIdentifier: String
    ) async throws -> AppWindowCloseDisposition {
        bundleIDs.append(bundleIdentifier)
        return disposition
    }

    func requestedBundleIDs() -> [String] {
        bundleIDs
    }
}

private actor DirectHandlerCancellationGate {
    private var pauseContinuation: CheckedContinuation<Void, Never>?
    private var paused = false
    private var pausedWaiters: [CheckedContinuation<Void, Never>] = []

    func pause() async {
        paused = true
        let waiters = pausedWaiters
        pausedWaiters.removeAll()
        for waiter in waiters {
            waiter.resume()
        }
        await withCheckedContinuation { continuation in
            pauseContinuation = continuation
        }
    }

    func waitUntilPaused() async {
        guard !paused else { return }
        await withCheckedContinuation { continuation in
            pausedWaiters.append(continuation)
        }
    }

    func release() {
        pauseContinuation?.resume()
        pauseContinuation = nil
    }
}

private actor DirectHandlerSignal {
    private var signaled = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    func signal() {
        signaled = true
        let currentWaiters = waiters
        waiters.removeAll()
        for waiter in currentWaiters {
            waiter.resume()
        }
    }

    func wait() async {
        guard !signaled else { return }
        await withCheckedContinuation { continuation in
            waiters.append(continuation)
        }
    }
}

private enum WebWorkspaceEvent: Sendable, Equatable {
    case defaultApplication(String)
    case canOpen(url: String, bundleID: String)
    case open(url: String, bundleID: String?)
}

private actor RecordingWebWorkspace: RealtimeWebWorkspaceServicing {
    private var resolvedDefaultApplications: [RealtimeResolvedApplication?]
    private var canOpenResponses: [Bool]
    private var recordedEvents: [WebWorkspaceEvent] = []

    init(
        defaultApplication: RealtimeResolvedApplication?,
        canOpen: Bool = true
    ) {
        resolvedDefaultApplications = [defaultApplication]
        canOpenResponses = [canOpen]
    }

    init(
        defaultApplications: [RealtimeResolvedApplication?],
        canOpenResponses: [Bool] = [true]
    ) {
        resolvedDefaultApplications = defaultApplications
        self.canOpenResponses = canOpenResponses
    }

    func defaultApplication(
        for url: URL
    ) async -> RealtimeResolvedApplication? {
        recordedEvents.append(.defaultApplication(url.absoluteString))
        guard !resolvedDefaultApplications.isEmpty else { return nil }
        if resolvedDefaultApplications.count == 1 {
            return resolvedDefaultApplications[0]
        }
        return resolvedDefaultApplications.removeFirst()
    }

    func application(
        _ application: RealtimeResolvedApplication,
        canOpen url: URL
    ) async -> Bool {
        recordedEvents.append(.canOpen(
            url: url.absoluteString,
            bundleID: application.entry.bundleID
        ))
        guard !canOpenResponses.isEmpty else { return false }
        if canOpenResponses.count == 1 {
            return canOpenResponses[0]
        }
        return canOpenResponses.removeFirst()
    }

    func open(
        _ url: URL,
        with application: RealtimeResolvedApplication?
    ) async throws {
        recordedEvents.append(.open(
            url: url.absoluteString,
            bundleID: application?.entry.bundleID
        ))
    }

    func events() -> [WebWorkspaceEvent] {
        recordedEvents
    }
}

private enum WebSearchDispatchEvent: Sendable, Equatable {
    case dispatch(query: String, bundleID: String)
}

private actor RecordingWebSearchDispatcher: RealtimeWebSearchDispatching {
    private let fails: Bool
    private var recordedEvents: [WebSearchDispatchEvent] = []

    init(fails: Bool = false) {
        self.fails = fails
    }

    func dispatch(
        query: String,
        application: RealtimeResolvedApplication
    ) async throws {
        recordedEvents.append(.dispatch(
            query: query,
            bundleID: application.entry.bundleID
        ))
        if fails {
            throw RealtimeDirectHandlerError.browserInteractionFailed
        }
    }

    func events() -> [WebSearchDispatchEvent] {
        recordedEvents
    }
}

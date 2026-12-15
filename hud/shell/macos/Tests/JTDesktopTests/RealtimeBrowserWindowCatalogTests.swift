import CoreGraphics
import Darwin
import Foundation
import JTWingmanComputerUse
import Testing
@testable import JTDesktop

struct RealtimeBrowserWindowCatalogTests {
    @Test func catalogFiltersBoundsAndOrdersVerifiedBrowserWindows()
        async throws
    {
        var windows = (1...35).map { index in
            ComputerUseWindowDescriptor(
                windowID: CGWindowID(index),
                ownerProcessIdentifier: index == 10 ? 77 : 78,
                ownerBundleIdentifier: index.isMultiple(of: 2)
                    ? "COM.APPLE.SAFARI"
                    : "com.google.Chrome",
                title: index == 10
                    ? "  Private\n" + String(repeating: "x", count: 240)
                    : "Window \(index)",
                isOnScreen: true,
                zOrder: index
            )
        }
        windows.append(ComputerUseWindowDescriptor(
            windowID: 999,
            ownerProcessIdentifier: 79,
            ownerBundleIdentifier: "com.apple.Notes",
            title: "Not a browser",
            isOnScreen: true,
            zOrder: 999
        ))
        windows.append(ComputerUseWindowDescriptor(
            windowID: 1_000,
            ownerProcessIdentifier: 77,
            ownerBundleIdentifier: "com.apple.Safari",
            title: "Off-screen browser window",
            isOnScreen: false,
            zOrder: 1_000
        ))
        let provider = SystemRealtimeBrowserWindowCatalogProvider(
            inspector: CatalogWindowInspector(windows: windows),
            hostStateProvider: {
                (
                    ["com.apple.safari", "com.google.chrome"],
                    77
                )
            }
        )

        let result = await provider.browserWindows()

        #expect(result.count == 32)
        #expect(result.first?.windowID == 10)
        #expect(result.first?.isFrontmost == true)
        #expect(result.dropFirst().allSatisfy { !$0.isFrontmost })
        #expect(result.allSatisfy { $0.windowID != 999 })
        #expect(result.allSatisfy { $0.windowID != 1_000 })
        #expect(result[1].windowID == 35)
        #expect(result.first?.title?.hasPrefix("Private ") == true)
        #expect(result.first?.title?.count == 200)
    }

    @Test func catalogPrefersTheAXFocusedWindowOverProcessZOrder()
        async
    {
        let backFocused = ComputerUseWindowDescriptor(
            windowID: 41,
            ownerProcessIdentifier: 77,
            ownerBundleIdentifier: "com.apple.Safari",
            title: "Focused",
            isOnScreen: true,
            zOrder: 1
        )
        let frontByZOrder = ComputerUseWindowDescriptor(
            windowID: 42,
            ownerProcessIdentifier: 77,
            ownerBundleIdentifier: "com.apple.Safari",
            title: "Front by z-order",
            isOnScreen: true,
            zOrder: 2
        )
        let provider = SystemRealtimeBrowserWindowCatalogProvider(
            inspector: CatalogWindowInspector(
                windows: [frontByZOrder, backFocused],
                focusedWindowID: backFocused.windowID
            ),
            hostStateProvider: {
                (["com.apple.safari"], 77)
            }
        )

        let result = await provider.browserWindows()

        #expect(result.first?.windowID == 41)
        #expect(result.first?.isFrontmost == true)
    }

    @Test func catalogUsesBrowserOwnersAndNeverInfersFromTitles() async {
        let provider = SystemRealtimeBrowserWindowCatalogProvider(
            inspector: CatalogWindowInspector(windows: [
                ComputerUseWindowDescriptor(
                    windowID: 41,
                    ownerProcessIdentifier: 71,
                    ownerBundleIdentifier: "com.openai.codex",
                    title: "ChatGPT",
                    isOnScreen: true,
                    zOrder: 3
                ),
                ComputerUseWindowDescriptor(
                    windowID: 42,
                    ownerProcessIdentifier: 72,
                    ownerBundleIdentifier: "org.example.url-handler",
                    title: "Google Chrome",
                    isOnScreen: true,
                    zOrder: 2
                ),
                ComputerUseWindowDescriptor(
                    windowID: 43,
                    ownerProcessIdentifier: 73,
                    ownerBundleIdentifier: "com.apple.Safari",
                    title: "ChatGPT",
                    isOnScreen: true,
                    zOrder: 1
                ),
            ]),
            hostStateProvider: {
                (
                    ["com.apple.safari"],
                    nil
                )
            }
        )

        let result = await provider.browserWindows()

        #expect(result.map(\.windowID) == [43])
        #expect(result.first?.title == "ChatGPT")
    }

    @Test func collectorExposesBrowserWindowsOnlyWhenNonempty() async {
        let window = RuntimeBrowserWindow(
            windowID: 42,
            bundleID: "com.apple.Safari",
            title: "Private Browsing",
            isFrontmost: true
        )
        let collector = RealtimeRuntimeContextCollector(
            inspector: CatalogRuntimeInspector(),
            browserWindowProvider: FixedBrowserWindowProvider(
                windows: [window]
            )
        )

        let context = await collector.collect(issues: []).context

        #expect(context.browserWindows == [window])
    }
}

private struct CatalogWindowInspector: ComputerUseWindowInspecting {
    let windows: [ComputerUseWindowDescriptor]
    let focusedWindowID: CGWindowID?

    init(
        windows: [ComputerUseWindowDescriptor],
        focusedWindowID: CGWindowID? = nil
    ) {
        self.windows = windows
        self.focusedWindowID = focusedWindowID
    }

    func usableWindows() -> [ComputerUseWindowDescriptor] { windows }

    func window(
        windowID: CGWindowID
    ) -> ComputerUseWindowDescriptor? {
        windows.first { $0.windowID == windowID }
    }

    func focusedWindow(
        processIdentifier: pid_t
    ) -> ComputerUseWindowDescriptor? {
        if let focusedWindowID {
            return windows.first {
                $0.ownerProcessIdentifier == processIdentifier
                    && $0.windowID == focusedWindowID
            }
        }
        return windows.first {
            $0.ownerProcessIdentifier == processIdentifier
        }
    }
}

private struct CatalogRuntimeInspector: RealtimeHostRuntimeInspecting {
    func runtimeSnapshot() async -> RealtimeHostRuntimeSnapshot {
        RealtimeHostRuntimeSnapshot(
            activeAppBundleID: "com.apple.Safari",
            runningAppBundleIDs: ["com.apple.Safari"]
        )
    }
}

private struct FixedBrowserWindowProvider:
    RealtimeBrowserWindowCatalogProviding
{
    let windows: [RuntimeBrowserWindow]

    func browserWindows() async -> [RuntimeBrowserWindow] { windows }
}

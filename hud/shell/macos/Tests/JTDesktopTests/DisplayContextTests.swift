import CoreGraphics
import Foundation
import ImageIO
@preconcurrency import ScreenCaptureKit
import Testing
@testable import JTDesktop

struct DisplayContextTests {
    /// Every display is captured, each under a number it keeps for the session: the main display
    /// first, then by label; a display that appears later takes the next number, and a new
    /// session numbers again from 1.
    @Test func capturesEveryDisplayWithStableNumbers() async {
        let main = descriptor(10, "Main", isMain: true)
        let left = descriptor(20, "Left")
        let right = descriptor(30, "Right")
        let capturer = ScriptedBatchDisplayCapturer(batches: [
            [capture(left, 2), capture(right, 3), capture(main, 1)],
            [capture(right, 6), capture(main, 4), capture(left, 5)],
            [
                capture(descriptor(30, "Right", isMain: true), 8),
                capture(left, 7),
            ],
        ])
        let collector = DisplayContextCollector(capturer: capturer)

        let first = await collector.collect()
        let second = await collector.collect()
        #expect(first.monitors == [
            MonitorReference(number: 1, label: "Main"),
            MonitorReference(number: 2, label: "Left"),
            MonitorReference(number: 3, label: "Right"),
        ])
        #expect(first.capturedDisplays.map(\.pngData) == [Data([1]), Data([2]), Data([3])])
        #expect(first.capturedDisplays.map(\.monitor) == first.monitors)
        #expect(second.monitors == first.monitors)
        #expect(second.capturedDisplays.map(\.pngData) == [Data([4]), Data([5]), Data([6])])

        await collector.beginSession()
        let reset = await collector.collect()
        #expect(reset.monitors == [
            MonitorReference(number: 1, label: "Right"),
            MonitorReference(number: 2, label: "Left"),
        ])
        #expect(await capturer.enumerationCount == 3)
        #expect(await capturer.capturedDisplayIDs == [
            10, 20, 30,
            10, 20, 30,
            30, 20,
        ])
    }

    @Test func aDisplayAddedLaterTakesTheNextNumber() async {
        let main = descriptor(10, "Main", isMain: true)
        let capturer = ScriptedBatchDisplayCapturer(batches: [
            [capture(main, 1)],
            [capture(descriptor(5, "Added"), 3), capture(main, 2)],
        ])
        let collector = DisplayContextCollector(capturer: capturer)

        _ = await collector.collect()
        let second = await collector.collect()

        #expect(second.monitors == [
            MonitorReference(number: 1, label: "Main"),
            MonitorReference(number: 2, label: "Added"),
        ])
    }

    @Test func cancellationStopsRemainingDisplayCaptures() async {
        let capturer = CancellationGatedDisplayCapturer()
        let collector = DisplayContextCollector(capturer: capturer)
        let collectionTask = Task { await collector.collect() }

        await capturer.waitUntilCaptureStarts()
        collectionTask.cancel()
        let collection = await collectionTask.value

        #expect(await capturer.captureAttemptCount == 1)
        #expect(await capturer.finishCount == 1)
        #expect(collection.capturedDisplays.isEmpty)
    }

    @Test func aNewSessionWaitsForTheCaptureInProgress() async {
        let capturer = ReplacementGatedDisplayCapturer()
        let collector = DisplayContextCollector(capturer: capturer)
        let retiringCollection = Task { await collector.collect() }

        await capturer.waitUntilFirstCaptureStarts()
        retiringCollection.cancel()
        let replacementCollection = Task {
            await collector.beginSession()
            return await collector.collect()
        }

        try? await Task.sleep(for: .milliseconds(20))
        #expect(await capturer.enumerationCount == 1)
        await capturer.releaseFirstCapture()

        _ = await retiringCollection.value
        let replacement = await replacementCollection.value
        #expect(await capturer.enumerationCount == 2)
        #expect(await capturer.overlappingBatchCount == 0)
        #expect(replacement.capturedDisplays.map(\.pngData) == [Data([2])])
    }

    /// Displays that were captured are kept when others fail; only when every display failed for
    /// want of the grant is screen context "permission required". An empty image is a failure.
    @Test func keepsPartialCapturesAndClassifiesFailures() async {
        let capturer = ScriptedBatchDisplayCapturer(batches: [[
            capture(descriptor(1, "Main", isMain: true), 1),
            failure(descriptor(2, "Left"), .permissionRequired),
            failure(descriptor(3, "Right"), .captureFailed),
            ScriptedDisplayCapture(display: descriptor(4, "Side"), outcome: .captured(Data())),
        ], [
            failure(descriptor(1, "Main", isMain: true), .permissionRequired),
        ], [
            failure(descriptor(1, "Main", isMain: true), .permissionRequired),
            failure(descriptor(2, "Left"), .captureFailed),
        ]])
        let collector = DisplayContextCollector(capturer: capturer)

        let partial = await collector.collect()
        #expect(partial.screenContextState == .enabled)
        #expect(partial.capturedDisplays.map(\.pngData) == [Data([1])])
        #expect(partial.failures == [
            DisplayCaptureFailure(monitor: MonitorReference(number: 2, label: "Left"), error: .permissionRequired),
            DisplayCaptureFailure(monitor: MonitorReference(number: 3, label: "Right"), error: .captureFailed),
            DisplayCaptureFailure(monitor: MonitorReference(number: 4, label: "Side"), error: .captureFailed),
        ])

        await collector.beginSession()
        let unavailable = await collector.collect()
        #expect(unavailable.screenContextState == .permissionRequired)
        #expect(unavailable.failures == [
            DisplayCaptureFailure(monitor: MonitorReference(number: 1, label: "Main"), error: .permissionRequired),
        ])

        let mixed = await collector.collect()
        #expect(mixed.screenContextState == .enabled)
        #expect(mixed.capturedDisplays.isEmpty)
    }

    /// Without the grant the capturer lists the displays but captures none, each "permission
    /// required", and never enumerates shareable content, which would raise macOS's request.
    @Test func aMissingGrantIsPermissionRequiredWithoutAsking() async throws {
        let capturer = ScreenCaptureKitDisplayCapturer(
            access: StandInAccess(granted: false),
            jtProcesses: JTProcesses(),
            windows: StandInWindows(records: []),
            screens: {
                [
                    2: DisplayDescriptor(displayID: 2, label: "Side", isMain: false),
                    1: DisplayDescriptor(displayID: 1, label: "Built-in (main)", isMain: true),
                ]
            }
        )
        let collection = await DisplayContextCollector(capturer: capturer).collect()

        #expect(collection.screenContextState == .permissionRequired)
        #expect(collection.monitors == [
            MonitorReference(number: 1, label: "Built-in (main)"),
            MonitorReference(number: 2, label: "Side"),
        ])
        #expect(collection.capturedDisplays.isEmpty)
        #expect(collection.failures.map(\.error) == [.permissionRequired, .permissionRequired])
    }

    /// The long edge is cut to 2048 pixels, PNG encoded; smaller images keep their size.
    @Test func capsTheLongEdgeAt2048AsPNG() throws {
        let data = try #require(ScreenCaptureKitDisplayCapturer.boundedPNGData(
            try image(width: 4_096, height: 1_024)
        ))
        let properties = try imageProperties(data)
        #expect(properties.type == "public.png")
        #expect(properties.width == 2_048)
        #expect(properties.height == 512)

        let tall = try #require(ScreenCaptureKitDisplayCapturer.boundedPNGData(
            try image(width: 1_000, height: 3_000)
        ))
        let tallProperties = try imageProperties(tall)
        #expect(tallProperties.width == 683)
        #expect(tallProperties.height == 2_048)

        let small = try #require(ScreenCaptureKitDisplayCapturer.boundedPNGData(
            try image(width: 64, height: 32)
        ))
        let smallProperties = try imageProperties(small)
        #expect(smallProperties.type == "public.png")
        #expect(smallProperties.width == 64)
        #expect(smallProperties.height == 32)
    }

    /// JT's own windows, the HUD's and the helper's, are left out of display captures; other
    /// apps' are kept.
    @Test func excludesJTsOwnProcess() {
        let jt = JTProcesses(helper: 5151, host: 4242).current
        #expect(ScreenCaptureKitDisplayCapturer.shouldExcludeApplication(processID: 4242, jtProcesses: jt))
        #expect(ScreenCaptureKitDisplayCapturer.shouldExcludeApplication(processID: 5151, jtProcesses: jt))
        #expect(!ScreenCaptureKitDisplayCapturer.shouldExcludeApplication(processID: 777, jtProcesses: jt))
    }

    /// Windows marked as not shareable are left out of display captures, as the look leaves
    /// them out; read-only and normal windows are kept, and so is a not-shareable mark on no
    /// window.
    @Test func leavesOutWindowsThatAreNotShareable() {
        let records = ScreenLookWindowRecord.records(from: [
            window(id: 11, pid: 300, sharing: CGWindowSharingType.none.rawValue),
            window(id: 12, pid: 301, sharing: CGWindowSharingType.readOnly.rawValue),
            window(id: 13, pid: 302, sharing: CGWindowSharingType.readWrite.rawValue),
            window(id: 0, pid: 303, sharing: CGWindowSharingType.none.rawValue),
            window(id: 14, pid: 300, sharing: CGWindowSharingType.none.rawValue),
        ])
        let notShareable = ScreenCaptureKitDisplayCapturer.notShareableWindowIDs(in: records)
        #expect(notShareable == [11, 14])

        let jt: Set<pid_t> = [4242]
        func excluded(_ id: CGWindowID, _ owner: pid_t?) -> Bool {
            ScreenCaptureKitDisplayCapturer.shouldExcludeWindow(
                windowID: id,
                ownerProcessID: owner,
                notShareable: notShareable,
                jtProcesses: jt
            )
        }
        #expect(excluded(11, 300))
        #expect(excluded(14, nil))
        #expect(!excluded(12, 301))
        #expect(!excluded(13, 302))
        #expect(!excluded(20, nil))
        #expect(excluded(30, 4242))
    }

    /// A declined capture is "permission required" by its stable code, whatever the language of
    /// its message; other failures are failures while the grant holds, and any failure is
    /// "permission required" once the grant is gone.
    @Test func aDeclinedCaptureIsPermissionRequiredByItsCode() {
        let declined = NSError(
            domain: SCStreamErrorDomain,
            code: SCStreamError.Code.userDeclined.rawValue,
            userInfo: [NSLocalizedDescriptionKey: "用户拒绝了屏幕录制"]
        )
        #expect(ScreenCaptureKitDisplayCapturer.captureError(
            for: declined,
            screenCaptureAccessGranted: true
        ) == .permissionRequired)

        let failedToStart = NSError(
            domain: SCStreamErrorDomain,
            code: SCStreamError.Code.failedToStart.rawValue,
            userInfo: [NSLocalizedDescriptionKey: "屏幕录制无法启动"]
        )
        #expect(ScreenCaptureKitDisplayCapturer.captureError(
            for: failedToStart,
            screenCaptureAccessGranted: true
        ) == .captureFailed)
        #expect(ScreenCaptureKitDisplayCapturer.captureError(
            for: failedToStart,
            screenCaptureAccessGranted: false
        ) == .permissionRequired)
    }

    private func descriptor(_ id: UInt32, _ label: String, isMain: Bool = false) -> DisplayDescriptor {
        DisplayDescriptor(displayID: id, label: label, isMain: isMain)
    }

    private func capture(_ display: DisplayDescriptor, _ byte: UInt8) -> ScriptedDisplayCapture {
        ScriptedDisplayCapture(display: display, outcome: .captured(Data([byte])))
    }

    private func failure(_ display: DisplayDescriptor, _ error: DisplayCaptureError) -> ScriptedDisplayCapture {
        ScriptedDisplayCapture(display: display, outcome: .failed(error))
    }

    private func window(id: UInt32, pid: Int32, sharing: UInt32) -> [String: Any] {
        [
            kCGWindowNumber as String: NSNumber(value: id),
            kCGWindowOwnerPID as String: NSNumber(value: pid),
            kCGWindowLayer as String: NSNumber(value: 0),
            kCGWindowAlpha as String: NSNumber(value: 1.0),
            kCGWindowSharingState as String: NSNumber(value: sharing),
            kCGWindowOwnerName as String: "App \(pid)",
        ]
    }

    private func image(width: Int, height: Int) throws -> CGImage {
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let context = try #require(CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.setFillColor(CGColor(colorSpace: colorSpace, components: [1, 0, 0, 1])!)
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        return try #require(context.makeImage())
    }

    private func imageProperties(_ data: Data) throws -> (type: String?, width: Int?, height: Int?) {
        let source = try #require(CGImageSourceCreateWithData(data as CFData, nil))
        let properties = try #require(
            CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        )
        return (
            CGImageSourceGetType(source) as String?,
            properties[kCGImagePropertyPixelWidth] as? Int,
            properties[kCGImagePropertyPixelHeight] as? Int
        )
    }
}

private struct StandInWindows: ScreenLookWindowSource {
    let records: [ScreenLookWindowRecord]
    func onScreenWindows() -> [ScreenLookWindowRecord] { records }
    func applicationName(processIdentifier: pid_t) -> String? { nil }
}

private struct StandInAccess: ScreenCaptureAccessChecking {
    let granted: Bool
    func isGranted() -> Bool { granted }
}

/// Answers each enumeration with the next scripted batch of displays and each capture with its
/// display's scripted outcome.
actor ScriptedBatchDisplayCapturer: DisplayCapturing {
    private var batches: [[ScriptedDisplayCapture]]
    private var activeOutcomes: [UInt32: ScriptedDisplayCaptureOutcome] = [:]
    private(set) var enumerationCount = 0
    private(set) var captureAttemptCount = 0
    private(set) var capturedDisplayIDs: [UInt32] = []

    init(batches: [[ScriptedDisplayCapture]]) {
        self.batches = batches
    }

    func currentDisplays() async -> [DisplayDescriptor] {
        enumerationCount += 1
        guard !batches.isEmpty else { return [] }
        let batch = batches.removeFirst()
        activeOutcomes = Dictionary(uniqueKeysWithValues: batch.map {
            ($0.display.displayID, $0.outcome)
        })
        return batch.map(\.display)
    }

    func captureDisplay(displayID: UInt32) async throws -> Data {
        captureAttemptCount += 1
        capturedDisplayIDs.append(displayID)
        guard let outcome = activeOutcomes[displayID] else {
            throw DisplayCaptureError.captureFailed
        }
        switch outcome {
        case .captured(let data):
            return data
        case .failed(let error):
            throw error
        }
    }

    func finishCapture() async {
        activeOutcomes.removeAll()
    }
}

private actor CancellationGatedDisplayCapturer: DisplayCapturing {
    private var captureStarted = false
    private var captureStartWaiters: [CheckedContinuation<Void, Never>] = []
    private(set) var captureAttemptCount = 0
    private(set) var finishCount = 0

    func currentDisplays() async -> [DisplayDescriptor] {
        [
            DisplayDescriptor(displayID: 1, label: "Main", isMain: true),
            DisplayDescriptor(displayID: 2, label: "Secondary", isMain: false),
        ]
    }

    func captureDisplay(displayID _: UInt32) async throws -> Data {
        captureAttemptCount += 1
        captureStarted = true
        let waiters = captureStartWaiters
        captureStartWaiters.removeAll()
        for waiter in waiters {
            waiter.resume()
        }
        try? await Task.sleep(for: .seconds(5))
        return Data([1])
    }

    func finishCapture() async {
        finishCount += 1
    }

    func waitUntilCaptureStarts() async {
        if captureStarted { return }
        await withCheckedContinuation { continuation in
            captureStartWaiters.append(continuation)
        }
    }
}

private actor ReplacementGatedDisplayCapturer: DisplayCapturing {
    private var firstCaptureStarted = false
    private var firstCaptureWaiters: [CheckedContinuation<Void, Never>] = []
    private var firstCaptureRelease: CheckedContinuation<Void, Never>?
    private var batchOpen = false
    private(set) var enumerationCount = 0
    private(set) var overlappingBatchCount = 0

    func currentDisplays() async -> [DisplayDescriptor] {
        if batchOpen { overlappingBatchCount += 1 }
        batchOpen = true
        enumerationCount += 1
        return [DisplayDescriptor(displayID: 1, label: "Main", isMain: true)]
    }

    func captureDisplay(displayID _: UInt32) async throws -> Data {
        guard enumerationCount == 1 else { return Data([2]) }
        firstCaptureStarted = true
        let waiters = firstCaptureWaiters
        firstCaptureWaiters.removeAll()
        for waiter in waiters { waiter.resume() }
        await withCheckedContinuation { continuation in
            firstCaptureRelease = continuation
        }
        return Data([1])
    }

    func finishCapture() async {
        batchOpen = false
    }

    func waitUntilFirstCaptureStarts() async {
        if firstCaptureStarted { return }
        await withCheckedContinuation { continuation in
            firstCaptureWaiters.append(continuation)
        }
    }

    func releaseFirstCapture() {
        firstCaptureRelease?.resume()
        firstCaptureRelease = nil
    }
}

struct ScriptedDisplayCapture: Sendable {
    let display: DisplayDescriptor
    let outcome: ScriptedDisplayCaptureOutcome
}

enum ScriptedDisplayCaptureOutcome: Sendable {
    case captured(Data)
    case failed(DisplayCaptureError)
}

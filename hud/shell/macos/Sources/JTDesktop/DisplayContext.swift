import AppKit
import CoreGraphics
import Darwin
import Foundation
import ImageIO
@preconcurrency import ScreenCaptureKit
import UniformTypeIdentifiers

public struct DisplayDescriptor: Sendable, Equatable {
    public let displayID: UInt32
    public let label: String
    public let isMain: Bool

    public init(displayID: UInt32, label: String, isMain: Bool) {
        self.displayID = displayID
        self.label = label
        self.isMain = isMain
    }
}

public enum DisplayCaptureError: Error, Sendable, Equatable {
    case permissionRequired
    case captureFailed
}

/// Whether current display screenshots reach JT: they do, or Screen Recording is not granted.
public enum ScreenContextState: String, Sendable, Equatable, Codable {
    case enabled
    case permissionRequired = "permission_required"
}

/// Lists and captures the displays. Nothing here asks for the Screen Recording grant; the HUD
/// does.
public protocol DisplayCapturing: Sendable {
    func currentDisplays() async -> [DisplayDescriptor]
    func captureDisplay(displayID: UInt32) async throws -> Data
    func finishCapture() async
}

public extension DisplayCapturing {
    func finishCapture() async {}
}

public struct CapturedDisplay: Sendable, Equatable {
    public static let mimeType = "image/png"

    public let monitor: MonitorReference
    public let pngData: Data

    public init(monitor: MonitorReference, pngData: Data) {
        self.monitor = monitor
        self.pngData = pngData
    }
}

public struct DisplayCaptureFailure: Sendable, Equatable {
    public let monitor: MonitorReference
    public let error: DisplayCaptureError

    public init(monitor: MonitorReference, error: DisplayCaptureError) {
        self.monitor = monitor
        self.error = error
    }
}

/// One capture of every display: their stable numbers, the images taken and the displays that
/// failed. Failures stay out of prompts.
public struct DisplayCollection: Sendable, Equatable {
    public let screenContextState: ScreenContextState
    public let monitors: [MonitorReference]
    public let capturedDisplays: [CapturedDisplay]
    public let failures: [DisplayCaptureFailure]

    public init(
        screenContextState: ScreenContextState = .enabled,
        monitors: [MonitorReference],
        capturedDisplays: [CapturedDisplay],
        failures: [DisplayCaptureFailure]
    ) {
        self.screenContextState = screenContextState
        self.monitors = monitors
        self.capturedDisplays = capturedDisplays
        self.failures = failures
    }
}

/// Captures every display, enumerated once per capture, one capture at a time. Each display
/// keeps its number for the session, the main display first.
public actor DisplayContextCollector {
    private let capturer: any DisplayCapturing
    private var monitorNumberByDisplayID: [UInt32: Int] = [:]
    private var nextMonitorNumber = 1
    private var captureBatchInProgress = false
    private var captureBatchWaiters: [CheckedContinuation<Void, Never>] = []

    public init(capturer: any DisplayCapturing = ScreenCaptureKitDisplayCapturer()) {
        self.capturer = capturer
    }

    /// Starts numbering the displays again, after any capture in progress.
    public func beginSession() async {
        await acquireCaptureBatch()
        defer { releaseCaptureBatch() }
        monitorNumberByDisplayID.removeAll(keepingCapacity: true)
        nextMonitorNumber = 1
    }

    public func collect() async -> DisplayCollection {
        await acquireCaptureBatch()
        defer { releaseCaptureBatch() }
        guard !Task.isCancelled else {
            return DisplayCollection(monitors: [], capturedDisplays: [], failures: [])
        }
        let displays = await capturer.currentDisplays()
        assignNumbers(to: displays)
        let ordered = displays.sorted {
            monitorNumber(for: $0.displayID) < monitorNumber(for: $1.displayID)
        }
        let monitors = ordered.map { display in
            MonitorReference(number: monitorNumber(for: display.displayID), label: display.label)
        }

        var captured: [CapturedDisplay] = []
        var failures: [DisplayCaptureFailure] = []
        for (display, monitor) in zip(ordered, monitors) {
            if Task.isCancelled { break }
            do {
                let data = try await capturer.captureDisplay(displayID: display.displayID)
                if Task.isCancelled { break }
                guard !data.isEmpty else {
                    throw DisplayCaptureError.captureFailed
                }
                captured.append(CapturedDisplay(monitor: monitor, pngData: data))
            } catch is CancellationError {
                break
            } catch let error as DisplayCaptureError {
                failures.append(DisplayCaptureFailure(monitor: monitor, error: error))
            } catch {
                failures.append(DisplayCaptureFailure(monitor: monitor, error: .captureFailed))
            }
        }
        await capturer.finishCapture()
        let screenContextState: ScreenContextState =
            captured.isEmpty
                && !failures.isEmpty
                && failures.allSatisfy { $0.error == .permissionRequired }
            ? .permissionRequired
            : .enabled
        return DisplayCollection(
            screenContextState: screenContextState,
            monitors: monitors,
            capturedDisplays: captured,
            failures: failures
        )
    }

    private func acquireCaptureBatch() async {
        guard !captureBatchInProgress else {
            await withCheckedContinuation { continuation in
                captureBatchWaiters.append(continuation)
            }
            return
        }
        captureBatchInProgress = true
    }

    private func releaseCaptureBatch() {
        guard !captureBatchWaiters.isEmpty else {
            captureBatchInProgress = false
            return
        }
        captureBatchWaiters.removeFirst().resume()
    }

    private func assignNumbers(to displays: [DisplayDescriptor]) {
        let unassigned = displays.filter {
            monitorNumberByDisplayID[$0.displayID] == nil
        }.sorted(by: ScreenCaptureKitDisplayCapturer.descriptorOrder)
        for display in unassigned {
            monitorNumberByDisplayID[display.displayID] = nextMonitorNumber
            nextMonitorNumber += 1
        }
    }

    private func monitorNumber(for displayID: UInt32) -> Int {
        monitorNumberByDisplayID[displayID] ?? .max
    }
}

/// Captures each display with ScreenCaptureKit, without the cursor, JT's own windows (the HUD's
/// and the helper's) or windows marked as not shareable, as a PNG whose long edge is at most 2048
/// pixels. Without the grant it captures nothing and each display is "permission required"; it
/// never asks.
public actor ScreenCaptureKitDisplayCapturer: DisplayCapturing {
    typealias ScreenDescriptors = @Sendable () async -> [UInt32: DisplayDescriptor]

    static let maximumImageDimension = 2_048
    private let access: any ScreenCaptureAccessChecking
    private let jtProcesses: JTProcesses
    private let windows: any ScreenLookWindowSource
    private let screens: ScreenDescriptors
    private var displayByID: [UInt32: SCDisplay] = [:]
    private var excludedWindows: [SCWindow] = []
    private var preparationError: DisplayCaptureError?

    public init(
        access: any ScreenCaptureAccessChecking = SystemScreenCaptureAccess(),
        jtProcesses: JTProcesses = .shared
    ) {
        self.init(
            access: access,
            jtProcesses: jtProcesses,
            windows: SystemScreenLookWindowSource(),
            screens: { await Self.screenMetadata() }
        )
    }

    init(
        access: any ScreenCaptureAccessChecking,
        jtProcesses: JTProcesses,
        windows: any ScreenLookWindowSource,
        screens: @escaping ScreenDescriptors
    ) {
        self.access = access
        self.jtProcesses = jtProcesses
        self.windows = windows
        self.screens = screens
    }

    public func currentDisplays() async -> [DisplayDescriptor] {
        displayByID.removeAll(keepingCapacity: true)
        excludedWindows.removeAll(keepingCapacity: true)
        preparationError = nil
        let screenMetadata = await screens()
        // Enumerating shareable content without the grant would raise macOS's request.
        guard access.isGranted() else {
            preparationError = .permissionRequired
            return screenMetadata.values.sorted(by: Self.descriptorOrder)
        }
        do {
            // Enumerate shareable content exactly once for this capture. The collector assigns
            // stable monitor numbers before any capture.
            let content = try await SCShareableContent.current
            displayByID = Dictionary(uniqueKeysWithValues: content.displays.map {
                ($0.displayID, $0)
            })
            // One filter excludes JT's windows and those marked as not shareable together.
            let notShareable = Self.notShareableWindowIDs(in: windows.onScreenWindows())
            let own = jtProcesses.current
            excludedWindows = content.windows.filter {
                Self.shouldExcludeWindow(
                    windowID: $0.windowID,
                    ownerProcessID: $0.owningApplication?.processID,
                    notShareable: notShareable,
                    jtProcesses: own
                )
            }
            return content.displays.map { display in
                screenMetadata[display.displayID]
                    ?? DisplayDescriptor(
                        displayID: display.displayID,
                        label: "Display \(display.displayID)",
                        isMain: false
                    )
            }
        } catch {
            preparationError = Self.captureError(
                for: error,
                screenCaptureAccessGranted: access.isGranted()
            )
            return screenMetadata.values.sorted(by: Self.descriptorOrder)
        }
    }

    public func captureDisplay(displayID: UInt32) async throws -> Data {
        if let preparationError { throw preparationError }
        guard let display = displayByID[displayID] else {
            throw DisplayCaptureError.captureFailed
        }
        do {
            let configuration = SCStreamConfiguration()
            configuration.width = max(1, display.width)
            configuration.height = max(1, display.height)
            configuration.showsCursor = false
            configuration.scalesToFit = false
            let filter = SCContentFilter(
                display: display,
                excludingWindows: excludedWindows
            )
            let image = try await SCScreenshotManager.captureImage(
                contentFilter: filter,
                configuration: configuration
            )
            guard let data = Self.boundedPNGData(image) else {
                throw DisplayCaptureError.captureFailed
            }
            return data
        } catch let error as DisplayCaptureError {
            throw error
        } catch {
            throw Self.captureError(for: error, screenCaptureAccessGranted: access.isGranted())
        }
    }

    public func finishCapture() async {
        displayByID.removeAll(keepingCapacity: true)
        excludedWindows.removeAll(keepingCapacity: true)
        preparationError = nil
    }

    nonisolated static func shouldExcludeApplication(
        processID: pid_t,
        jtProcesses: Set<pid_t>
    ) -> Bool {
        jtProcesses.contains(processID)
    }

    /// The on-screen windows whose sharing state is none, as the look leaves them out.
    nonisolated static func notShareableWindowIDs(
        in records: [ScreenLookWindowRecord]
    ) -> Set<CGWindowID> {
        Set(records.filter {
            $0.windowID != 0 && $0.sharingState == Int(CGWindowSharingType.none.rawValue)
        }.map(\.windowID))
    }

    nonisolated static func shouldExcludeWindow(
        windowID: CGWindowID,
        ownerProcessID: pid_t?,
        notShareable: Set<CGWindowID>,
        jtProcesses: Set<pid_t>
    ) -> Bool {
        if notShareable.contains(windowID) { return true }
        guard let ownerProcessID else { return false }
        return shouldExcludeApplication(processID: ownerProcessID, jtProcesses: jtProcesses)
    }

    @MainActor
    private static func screenMetadata() -> [UInt32: DisplayDescriptor] {
        let mainDisplayID = CGMainDisplayID()
        return Dictionary(uniqueKeysWithValues: NSScreen.screens.compactMap { screen in
            guard let displayID = displayID(screen) else { return nil }
            let isMain = displayID == mainDisplayID
            let label = isMain ? "\(screen.localizedName) (main)" : screen.localizedName
            return (displayID, DisplayDescriptor(displayID: displayID, label: label, isMain: isMain))
        })
    }

    nonisolated static func descriptorOrder(
        _ lhs: DisplayDescriptor,
        _ rhs: DisplayDescriptor
    ) -> Bool {
        if lhs.isMain != rhs.isMain { return lhs.isMain }
        let labels = lhs.label.localizedCaseInsensitiveCompare(rhs.label)
        if labels != .orderedSame { return labels == .orderedAscending }
        return lhs.displayID < rhs.displayID
    }

    nonisolated static func captureError(
        for error: any Error,
        screenCaptureAccessGranted: Bool = CGPreflightScreenCaptureAccess()
    ) -> DisplayCaptureError {
        let error = error as NSError
        let permissionWasDeclined = error.domain == SCStreamErrorDomain
            && error.code == SCStreamError.Code.userDeclined.rawValue
        let message = error.localizedDescription.lowercased()
        if permissionWasDeclined
            || message.contains("permission")
            || message.contains("not authorized")
            || message.contains("declined")
            || message.contains("denied")
            || !screenCaptureAccessGranted
        {
            return .permissionRequired
        }
        return .captureFailed
    }

    @MainActor
    private static func displayID(_ screen: NSScreen) -> UInt32? {
        let key = NSDeviceDescriptionKey("NSScreenNumber")
        return (screen.deviceDescription[key] as? NSNumber)?.uint32Value
    }

    nonisolated static func boundedPNGData(_ image: CGImage) -> Data? {
        let largest = max(image.width, image.height)
        let output: CGImage
        if largest > maximumImageDimension {
            let scale = CGFloat(maximumImageDimension) / CGFloat(largest)
            let width = max(1, Int((CGFloat(image.width) * scale).rounded()))
            let height = max(1, Int((CGFloat(image.height) * scale).rounded()))
            guard let resized = resizedImage(image, width: width, height: height) else {
                return nil
            }
            output = resized
        } else {
            output = image
        }

        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data,
            UTType.png.identifier as CFString,
            1,
            nil
        ) else {
            return nil
        }
        CGImageDestinationAddImage(destination, output, nil)
        guard CGImageDestinationFinalize(destination) else { return nil }
        return data as Data
    }

    private static func resizedImage(_ image: CGImage, width: Int, height: Int) -> CGImage? {
        guard let context = CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return nil
        }
        context.interpolationQuality = .high
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return context.makeImage()
    }
}

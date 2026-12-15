import AppKit
import CoreGraphics
import Dispatch
import Foundation
@preconcurrency import ScreenCaptureKit

@_silgen_name("CGWindowListCreateImage")
private func legacyCGWindowListCreateImage(
    _ screenBounds: CGRect,
    _ listOption: CGWindowListOption,
    _ windowID: CGWindowID,
    _ imageOption: CGWindowImageOption
) -> CGImage?

let screenshotCaptureTimeout: TimeInterval = 5
let screenshotCaptureRetryDelayNanoseconds: UInt64 = 250_000_000
let windowCapturePlanCacheTTL: TimeInterval = 2
let windowCapturePlanCacheCapacity = 32

struct TimedCache<Key: Hashable, Value> {
    private struct Entry {
        let value: Value
        let insertedAt: TimeInterval
        let sequence: UInt64
    }

    private let ttl: TimeInterval
    private let capacity: Int
    private var nextSequence: UInt64 = 0
    private var entries: [Key: Entry] = [:]

    init(ttl: TimeInterval, capacity: Int) {
        self.ttl = ttl
        self.capacity = capacity
    }

    var count: Int {
        entries.count
    }

    mutating func insert(_ value: Value, for key: Key, now: TimeInterval) {
        guard capacity > 0 else {
            return
        }

        entries = entries.filter { _, entry in
            max(0, now - entry.insertedAt) < ttl
        }

        if entries[key] == nil {
            while entries.count >= capacity,
                  let oldest = entries.min(by: { $0.value.sequence < $1.value.sequence })?.key
            {
                entries.removeValue(forKey: oldest)
            }
        }

        let sequence = nextSequence
        nextSequence &+= 1
        entries[key] = Entry(value: value, insertedAt: now, sequence: sequence)
    }

    mutating func value(for key: Key, now: TimeInterval) -> Value? {
        guard let entry = entries[key] else {
            return nil
        }
        guard max(0, now - entry.insertedAt) < ttl else {
            entries.removeValue(forKey: key)
            return nil
        }
        return entry.value
    }

    @discardableResult
    mutating func removeValue(for key: Key, where predicate: (Value) -> Bool) -> Bool {
        guard let entry = entries[key], predicate(entry.value) else {
            return false
        }
        entries.removeValue(forKey: key)
        return true
    }
}

struct WindowCaptureIdentity: Equatable {
    let pid: pid_t
    let layer: Int
    private let x: UInt64
    private let y: UInt64
    private let width: UInt64
    private let height: UInt64

    init(pid: pid_t, layer: Int, bounds: CGRect) {
        self.pid = pid
        self.layer = layer
        self.x = Double(bounds.origin.x).bitPattern
        self.y = Double(bounds.origin.y).bitPattern
        self.width = Double(bounds.width).bitPattern
        self.height = Double(bounds.height).bitPattern
    }

    var bounds: CGRect {
        CGRect(
            x: Double(bitPattern: x),
            y: Double(bitPattern: y),
            width: Double(bitPattern: width),
            height: Double(bitPattern: height)
        )
    }
}

private final class WindowCapturePlan: @unchecked Sendable {
    let filter: SCContentFilter
    let configuration: SCStreamConfiguration
    let identity: WindowCaptureIdentity

    init(
        filter: SCContentFilter,
        configuration: SCStreamConfiguration,
        identity: WindowCaptureIdentity
    ) {
        self.filter = filter
        self.configuration = configuration
        self.identity = identity
    }
}

private final class WindowCapturePlanCache: @unchecked Sendable {
    private let lock = NSLock()
    private var cache = TimedCache<CGWindowID, WindowCapturePlan>(
        ttl: windowCapturePlanCacheTTL,
        capacity: windowCapturePlanCacheCapacity
    )

    func value(for windowID: CGWindowID) -> WindowCapturePlan? {
        lock.withLock {
            cache.value(for: windowID, now: ProcessInfo.processInfo.systemUptime)
        }
    }

    func insert(_ plan: WindowCapturePlan, for windowID: CGWindowID) {
        lock.withLock {
            cache.insert(plan, for: windowID, now: ProcessInfo.processInfo.systemUptime)
        }
    }

    func remove(_ plan: WindowCapturePlan, for windowID: CGWindowID) {
        _ = lock.withLock {
            cache.removeValue(for: windowID) { $0 === plan }
        }
    }
}

private let windowCapturePlanCache = WindowCapturePlanCache()

enum CaptureIdentityValidation<Payload> {
    case matched(Payload)
    case changed(WindowCaptureIdentity)
}

func captureThenValidateIdentity<Payload>(
    expectedIdentity: WindowCaptureIdentity,
    capture: () async throws -> Payload,
    currentIdentity: () throws -> WindowCaptureIdentity
) async throws -> CaptureIdentityValidation<Payload> {
    let payload = try await capture()
    let actualIdentity = try currentIdentity()
    if actualIdentity == expectedIdentity {
        return .matched(payload)
    }
    return .changed(actualIdentity)
}

public struct WindowCapture {
    let windowID: CGWindowID
    let layer: Int
    private let pid: pid_t
    private let bounds: CGRect

    static func resolve(record: SnapshotWindowRecord) -> WindowCapture {
        WindowCapture(
            windowID: record.windowID,
            layer: record.layer,
            pid: record.pid,
            bounds: record.bounds
        )
    }

    public static func resolve(
        for pid: pid_t,
        titleHint: String?,
        preferredWindowID: CGWindowID? = nil
    ) -> WindowCapture? {
        guard let infoList = CGWindowListCopyWindowInfo([.excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
            return nil
        }

        let candidates = candidates(from: infoList, pid: pid)
        guard let best = preferredWindowCaptureCandidate(
            candidates,
            titleHint: titleHint,
            preferredWindowID: preferredWindowID
        ) else {
            return nil
        }

        return WindowCapture(
            windowID: best.windowID,
            layer: best.layer,
            pid: best.pid,
            bounds: best.bounds
        )
    }

    static func candidates(from infoList: [[String: Any]], pid: pid_t) -> [WindowCaptureCandidate] {
        infoList.enumerated().compactMap { offset, info -> WindowCaptureCandidate? in
            guard
                let rawPID = intValue(info[kCGWindowOwnerPID as String]),
                pid_t(rawPID) == pid,
                let rawWindowID = intValue(info[kCGWindowNumber as String]),
                let windowID = UInt32(exactly: rawWindowID),
                let layer = intValue(info[kCGWindowLayer as String]),
                let boundsDictionary = info[kCGWindowBounds as String] as? NSDictionary,
                let bounds = CGRect(dictionaryRepresentation: boundsDictionary)
            else {
                return nil
            }

            let title = info[kCGWindowName as String] as? String
            let area = Int(bounds.width * bounds.height)
            return WindowCaptureCandidate(
                windowID: CGWindowID(windowID),
                pid: pid,
                layer: layer,
                bounds: bounds,
                title: title,
                area: area,
                frontToBackIndex: offset
            )
        }
    }

    private static func intValue(_ value: Any?) -> Int? {
        if let value = value as? Int {
            return value
        }

        if let value = value as? NSNumber {
            return value.intValue
        }

        return nil
    }

    static func captureImage(
        windowID: CGWindowID,
        pid: pid_t,
        bounds: CGRect
    ) async throws -> CapturedWindowImage {
        let image = try await captureImageWithFallback(
            sckCapture: {
                try await captureImageUsingPlanCache(windowID: windowID, pid: pid)
            },
            legacyCapture: {
                legacyCaptureWindow(windowID: windowID)
            }
        )
        let captureBounds = SnapshotWindowRecord.current(windowID: windowID)?.bounds ?? bounds
        return CapturedWindowImage(image: image, windowBounds: captureBounds)
    }

    private static func captureImageUsingPlanCache(
        windowID: CGWindowID,
        pid: pid_t
    ) async throws -> CGImage {
        let identity = try currentCaptureIdentity(windowID: windowID, pid: pid)
        if let plan = windowCapturePlanCache.value(for: windowID) {
            if plan.identity == identity {
                let validation: CaptureIdentityValidation<CGImage>
                do {
                    validation = try await captureAndValidate(
                        plan: plan,
                        windowID: windowID,
                        pid: pid
                    )
                } catch let firstError {
                    windowCapturePlanCache.remove(plan, for: windowID)
                    if case .permissionDenied = classify(firstError) {
                        throw firstError
                    }

                    let rebuilt: WindowCapturePlan
                    do {
                        rebuilt = try await buildCapturePlan(
                            windowID: windowID,
                            identity: identity
                        )
                    } catch let buildError {
                        throw cachedPlanRebuildError(
                            windowID: windowID,
                            firstError: firstError,
                            buildError: buildError
                        )
                    }
                    windowCapturePlanCache.insert(rebuilt, for: windowID)
                    let retryValidation: CaptureIdentityValidation<CGImage>
                    do {
                        retryValidation = try await captureAndValidate(
                            plan: rebuilt,
                            windowID: windowID,
                            pid: pid
                        )
                    } catch let retryError {
                        windowCapturePlanCache.remove(rebuilt, for: windowID)
                        if case .permissionDenied = classify(retryError) {
                            throw retryError
                        }
                        throw WindowCaptureError.captureFailed(
                            "Cached ScreenCaptureKit plan failed for window \(windowID): "
                                + "\(firstError.localizedDescription); retry after rebuild failed: "
                                + retryError.localizedDescription
                        )
                    }
                    switch retryValidation {
                    case let .matched(image):
                        return image
                    case .changed:
                        windowCapturePlanCache.remove(rebuilt, for: windowID)
                        throw WindowCaptureError.captureFailed(
                            "Cached ScreenCaptureKit plan failed for window \(windowID): "
                                + "\(firstError.localizedDescription); "
                                + "window changed identity during retry."
                        )
                    }
                }
                switch validation {
                case let .matched(image):
                    return image
                case let .changed(actualIdentity):
                    return try await retryAfterIdentityChange(
                        windowID: windowID,
                        pid: pid,
                        stalePlan: plan,
                        actualIdentity: actualIdentity
                    )
                }
            }
            windowCapturePlanCache.remove(plan, for: windowID)
        }

        let plan = try await buildCapturePlan(windowID: windowID, identity: identity)
        windowCapturePlanCache.insert(plan, for: windowID)
        do {
            switch try await captureAndValidate(
                plan: plan,
                windowID: windowID,
                pid: pid
            ) {
            case let .matched(image):
                return image
            case let .changed(actualIdentity):
                return try await retryAfterIdentityChange(
                    windowID: windowID,
                    pid: pid,
                    stalePlan: plan,
                    actualIdentity: actualIdentity
                )
            }
        } catch {
            windowCapturePlanCache.remove(plan, for: windowID)
            throw error
        }
    }

    private static func currentCaptureIdentity(
        windowID: CGWindowID,
        pid: pid_t
    ) throws -> WindowCaptureIdentity {
        guard let record = SnapshotWindowRecord.allWindows().first(where: { $0.windowID == windowID }),
              record.pid == pid
        else {
            throw WindowCaptureError.windowNotFound(windowID)
        }
        return WindowCaptureIdentity(pid: record.pid, layer: record.layer, bounds: record.bounds)
    }

    private static func buildCapturePlan(
        windowID: CGWindowID,
        identity: WindowCaptureIdentity
    ) async throws -> WindowCapturePlan {
        let shareableContent = try await SCShareableContent.current
        guard let window = shareableContent.windows.first(where: { $0.windowID == windowID }),
              let ownerPID = window.owningApplication?.processID
        else {
            throw WindowCaptureError.windowNotFound(windowID)
        }
        let actualIdentity = WindowCaptureIdentity(
            pid: ownerPID,
            layer: window.windowLayer,
            bounds: window.frame
        )
        guard actualIdentity == identity else {
            throw WindowCaptureError.captureFailed(
                "Window identity changed while ScreenCaptureKit prepared window \(windowID)."
            )
        }

        let configuration = SCStreamConfiguration()
        let scaleFactor = bestEffortScaleFactor(for: identity.bounds)
        configuration.width = max(1, Int(ceil(identity.bounds.width * scaleFactor)))
        configuration.height = max(1, Int(ceil(identity.bounds.height * scaleFactor)))
        configuration.showsCursor = false
        configuration.scalesToFit = false
        configuration.ignoreShadowsSingleWindow = true
        configuration.ignoreGlobalClipSingleWindow = true
        if #available(macOS 14.2, *) { configuration.includeChildWindows = false }

        return WindowCapturePlan(
            filter: SCContentFilter(desktopIndependentWindow: window),
            configuration: configuration,
            identity: identity
        )
    }

    private static func captureAndValidate(
        plan: WindowCapturePlan,
        windowID: CGWindowID,
        pid: pid_t
    ) async throws -> CaptureIdentityValidation<CGImage> {
        try await captureThenValidateIdentity(
            expectedIdentity: plan.identity,
            capture: {
                try await SCScreenshotManager.captureImage(
                    contentFilter: plan.filter,
                    configuration: plan.configuration
                )
            },
            currentIdentity: {
                try currentCaptureIdentity(windowID: windowID, pid: pid)
            }
        )
    }

    private static func retryAfterIdentityChange(
        windowID: CGWindowID,
        pid: pid_t,
        stalePlan: WindowCapturePlan,
        actualIdentity: WindowCaptureIdentity
    ) async throws -> CGImage {
        windowCapturePlanCache.remove(stalePlan, for: windowID)
        let rebuilt = try await buildCapturePlan(windowID: windowID, identity: actualIdentity)
        windowCapturePlanCache.insert(rebuilt, for: windowID)
        do {
            switch try await captureAndValidate(
                plan: rebuilt,
                windowID: windowID,
                pid: pid
            ) {
            case let .matched(image):
                return image
            case .changed:
                windowCapturePlanCache.remove(rebuilt, for: windowID)
                throw WindowCaptureError.captureFailed(
                    "Window identity changed again while ScreenCaptureKit retried window \(windowID)."
                )
            }
        } catch {
            windowCapturePlanCache.remove(rebuilt, for: windowID)
            throw error
        }
    }

    static func captureImageWithFallback(
        sckCapture: () async throws -> CGImage,
        legacyCapture: () -> CGImage?,
        retryDelay: () async -> Void = {
            try? await Task.sleep(nanoseconds: screenshotCaptureRetryDelayNanoseconds)
        }
    ) async throws -> CGImage {
        let captureError: WindowCaptureError
        do {
            return try await captureSCKWithRetry(
                sckCapture: sckCapture,
                retryDelay: retryDelay
            )
        } catch {
            captureError = classify(error)
        }

        if case .permissionDenied = captureError {
            throw captureError
        }

        if let fallback = legacyCapture(), isUsableLegacyImage(fallback) {
            return fallback
        }

        throw captureError
    }

    static func cachedPlanRebuildError(
        windowID: CGWindowID,
        firstError: Error,
        buildError: Error
    ) -> WindowCaptureError {
        let classifiedBuildError = classify(buildError)
        if case .permissionDenied = classifiedBuildError {
            return classifiedBuildError
        }
        return .captureFailed(
            "Cached ScreenCaptureKit plan failed for window \(windowID): "
                + "\(firstError.localizedDescription); rebuild failed: "
                + buildError.localizedDescription
        )
    }

    private static func captureSCKWithRetry(
        sckCapture: () async throws -> CGImage,
        retryDelay: () async -> Void
    ) async throws -> CGImage {
        do {
            return try await sckCapture()
        } catch {
            let classified = classify(error)
            guard case .streamingFailed = classified else {
                throw classified
            }

            await retryDelay()
            do {
                return try await sckCapture()
            } catch {
                throw classify(error)
            }
        }
    }

    private static func legacyCaptureWindow(windowID: CGWindowID) -> CGImage? {
        let image = legacyCGWindowImage(
            windowID: windowID,
            listOption: .optionIncludingWindow,
            imageOption: [.boundsIgnoreFraming, .bestResolution]
        )
        guard let image, isUsableLegacyImage(image) else {
            return nil
        }

        return image
    }

    static func isUsableLegacyImage(_ image: CGImage) -> Bool {
        image.width > 1 && image.height > 1
    }

    private static func legacyCGWindowImage(
        windowID: CGWindowID,
        listOption: CGWindowListOption,
        imageOption: CGWindowImageOption
    ) -> CGImage? {
        legacyCGWindowListCreateImage(.null, listOption, windowID, imageOption)
    }

    static func classify(_ error: Error) -> WindowCaptureError {
        if let error = error as? WindowCaptureError {
            return error
        }

        let nsError = error as NSError
        let message = nsError.localizedDescription.lowercased()

        if message.contains("permission") || message.contains("not authorized")
            || message.contains("declined") || message.contains("denied")
            || nsError.localizedDescription.contains("許可")
            || nsError.localizedDescription.contains("拒否")
        {
            return .permissionDenied
        }

        let isSCStreamDomain = nsError.domain == "SCStreamErrorDomain"
            || nsError.domain == "com.apple.ScreenCaptureKit.SCStreamErrorDomain"
        if (isSCStreamDomain && nsError.code == -3801)
            || message.contains("could not start streaming")
            || message.contains("streaming")
            || nsError.localizedDescription.contains("ストリーミング")
        {
            return .streamingFailed(nsError.localizedDescription)
        }

        return .captureFailed(nsError.localizedDescription)
    }

    static func bestEffortScaleFactor(for bounds: CGRect) -> CGFloat {
        var bestScreen: NSScreen?
        var bestArea: CGFloat = 0

        for screen in NSScreen.screens {
            let intersection = screen.frame.intersection(bounds)
            guard !intersection.isNull else {
                continue
            }

            let area = intersection.width * intersection.height
            if area > bestArea {
                bestArea = area
                bestScreen = screen
            }
        }

        return (bestScreen ?? NSScreen.main)?.backingScaleFactor ?? 1
    }

    public func pngResultIfAvailable() -> WindowCapturePNGResult {
        let imageResult = WindowScreenshotCapture(
            windowID: windowID,
            pid: pid,
            bounds: bounds
        ).imageIfAvailable()
        guard let image = imageResult.image else {
            return WindowCapturePNGResult(
                png: nil,
                windowBounds: nil,
                diagnostic: imageResult.diagnostic
            )
        }

        guard let png = boundedScreenshotPNG(for: image) else {
            return WindowCapturePNGResult(
                png: nil,
                windowBounds: nil,
                diagnostic: "png_encoding_failed"
            )
        }

        guard screenshotFrameIsCoherent(
            screenshotPixelSize: png.pixelSize,
            windowBounds: imageResult.windowBounds
        ) else {
            return WindowCapturePNGResult(
                png: nil,
                windowBounds: nil,
                diagnostic: "screenshot_frame_mismatch"
            )
        }

        return WindowCapturePNGResult(
            png: png,
            windowBounds: imageResult.windowBounds,
            diagnostic: nil
        )
    }

    func pngDataIfAvailable() -> Data? {
        pngResultIfAvailable().png?.data
    }
}

public struct WindowCapturePNGResult {
    public let png: WindowScreenshotPNG?
    public let windowBounds: CGRect?
    public let diagnostic: String?
}

struct CapturedWindowImage: @unchecked Sendable {
    let image: CGImage
    let windowBounds: CGRect
}

private struct WindowCaptureImageResult {
    let image: CGImage?
    let windowBounds: CGRect?
    let diagnostic: String?
}

private final class WindowScreenshotCapture: @unchecked Sendable {
    private let startedAt = Date()
    private let semaphore: DispatchSemaphore
    private let resultBox: AsyncResultBox<CapturedWindowImage>
    private let task: Task<Void, Never>

    init(windowID: CGWindowID, pid: pid_t, bounds: CGRect) {
        let semaphore = DispatchSemaphore(value: 0)
        let resultBox = AsyncResultBox<CapturedWindowImage>()
        self.semaphore = semaphore
        self.resultBox = resultBox
        self.task = Self.startTask(
            windowID: windowID,
            pid: pid,
            bounds: bounds,
            semaphore: semaphore,
            resultBox: resultBox
        )
    }

    func imageIfAvailable() -> WindowCaptureImageResult {
        let remainingTimeout = max(0, screenshotCaptureTimeout - Date().timeIntervalSince(startedAt))
        guard waitForSignal(timeout: remainingTimeout) else {
            task.cancel()
            return WindowCaptureImageResult(
                image: nil,
                windowBounds: nil,
                diagnostic: "screenshot_capture_timeout"
            )
        }

        guard let result = resultBox.result else {
            return WindowCaptureImageResult(
                image: nil,
                windowBounds: nil,
                diagnostic: "screenshot_capture_no_result"
            )
        }

        do {
            let captured = try result.get()
            return WindowCaptureImageResult(
                image: captured.image,
                windowBounds: captured.windowBounds,
                diagnostic: nil
            )
        } catch {
            return WindowCaptureImageResult(
                image: nil,
                windowBounds: nil,
                diagnostic: Self.diagnostic(for: error)
            )
        }
    }

    private func waitForSignal(timeout: TimeInterval) -> Bool {
        if Thread.isMainThread {
            let deadline = Date(timeIntervalSinceNow: timeout)
            while semaphore.wait(timeout: .now()) == .timedOut {
                if Date() >= deadline {
                    return false
                }

                RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01))
            }
            return true
        }

        return semaphore.wait(timeout: .now() + timeout) == .success
    }

    private static func startTask(
        windowID: CGWindowID,
        pid: pid_t,
        bounds: CGRect,
        semaphore: DispatchSemaphore,
        resultBox: AsyncResultBox<CapturedWindowImage>
    ) -> Task<Void, Never> {
        Task.detached {
            do {
                resultBox.result = .success(
                    try await WindowCapture.captureImage(
                        windowID: windowID,
                        pid: pid,
                        bounds: bounds
                    )
                )
            } catch {
                resultBox.result = .failure(error)
            }

            semaphore.signal()
        }
    }

    private static func diagnostic(for error: Error) -> String {
        switch WindowCapture.classify(error) {
        case .permissionDenied:
            return "permission_denied"
        case .streamingFailed:
            return "streaming_failed"
        case .captureFailed:
            return "capture_failed"
        case .windowNotFound:
            return "window_not_found"
        }
    }
}

enum WindowCaptureError: LocalizedError, Equatable {
    case permissionDenied
    case streamingFailed(String)
    case captureFailed(String)
    case windowNotFound(CGWindowID)

    var errorDescription: String? {
        switch self {
        case .permissionDenied:
            return "Screen Recording permission is required to capture app windows."
        case .streamingFailed(let reason), .captureFailed(let reason):
            return reason
        case .windowNotFound(let windowID):
            return "Window \(windowID) is no longer available for capture."
        }
    }
}

struct WindowCaptureCandidate: Equatable {
    let windowID: CGWindowID
    let pid: pid_t
    let layer: Int
    let bounds: CGRect
    let title: String?
    let area: Int
    let frontToBackIndex: Int
}

func preferredWindowCaptureCandidate(
    _ candidates: [WindowCaptureCandidate],
    titleHint: String?,
    preferredWindowID: CGWindowID? = nil
) -> WindowCaptureCandidate? {
    if let preferredWindowID {
        return candidates.first { $0.windowID == preferredWindowID }
    }

    let usable = candidates
        .filter { $0.layer == 0 && $0.area >= 20_000 }
        .sorted { lhs, rhs in
            lhs.frontToBackIndex < rhs.frontToBackIndex
        }

    guard !usable.isEmpty else {
        return candidates.sorted { lhs, rhs in
            lhs.area > rhs.area
        }.first
    }

    guard let titleHint, !titleHint.isEmpty,
          let hinted = usable.first(where: { $0.title == titleHint })
    else {
        return usable.first
    }

    guard let frontmost = usable.first else {
        return hinted
    }

    if frontmost.windowID != hinted.windowID,
       frontmost.bounds.intersects(hinted.bounds)
    {
        return frontmost
    }

    return hinted
}

private final class AsyncResultBox<T>: @unchecked Sendable {
    var result: Result<T, Error>?
}

enum BlockingAsyncBridge {
    static func run<T>(
        timeout: TimeInterval? = nil,
        _ operation: @escaping @Sendable () async throws -> T
    ) throws -> T {
        let semaphore = DispatchSemaphore(value: 0)
        let resultBox = AsyncResultBox<T>()

        let task = Task.detached {
            do {
                resultBox.result = .success(try await operation())
            } catch {
                resultBox.result = .failure(error)
            }

            semaphore.signal()
        }

        guard waitForSignal(semaphore, timeout: timeout) else {
            task.cancel()
            throw ComputerUseError.stateUnavailable("ScreenCaptureKit screenshot task timed out after \(timeout ?? 0) seconds.")
        }

        guard let result = resultBox.result else {
            throw ComputerUseError.stateUnavailable("ScreenCaptureKit screenshot task finished without producing a result.")
        }

        return try result.get()
    }

    private static func waitForSignal(_ semaphore: DispatchSemaphore, timeout: TimeInterval?) -> Bool {
        let deadline = timeout.map { Date(timeIntervalSinceNow: $0) }

        if Thread.isMainThread {
            while semaphore.wait(timeout: .now()) == .timedOut {
                if let deadline, Date() >= deadline {
                    return false
                }

                RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01))
            }
            return true
        }

        if let timeout {
            return semaphore.wait(timeout: .now() + timeout) == .success
        }

        semaphore.wait()
        return true
    }
}

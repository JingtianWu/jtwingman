import AppKit
import Carbon
import CoreServices
import Dispatch
import Foundation
import os

struct ListedAppDescriptor: Equatable, Sendable {
    let name: String
    let bundleIdentifier: String
    let isRunning: Bool
    let isFrontmost: Bool
    let lastUsed: Date?
    let uses: Int?

    var renderedLine: String {
        var markers: [String] = []
        if isFrontmost {
            markers.append("frontmost")
        }
        if isRunning {
            markers.append("running")
        }
        if let lastUsed {
            markers.append("last-used=\(AppDiscovery.usageDateFormatter.string(from: lastUsed))")
        }
        if let uses {
            markers.append("uses=\(uses)")
        }

        return "\(name) — \(bundleIdentifier) [\(markers.joined(separator: ", "))]"
    }
}

public struct InstalledAppDescriptor: Equatable, Sendable {
    public let name: String
    public let bundleIdentifier: String

    public init(name: String, bundleIdentifier: String) {
        self.name = name
        self.bundleIdentifier = bundleIdentifier
    }

    var renderedLine: String {
        "\(name) — \(bundleIdentifier)"
    }
}

struct AppDiscoveryRecord: Equatable, Sendable {
    let name: String
    let bundleIdentifier: String?
    let executableName: String?
    let pid: pid_t

    init(
        name: String,
        bundleIdentifier: String?,
        executableName: String? = nil,
        pid: pid_t
    ) {
        self.name = name
        self.bundleIdentifier = bundleIdentifier
        self.executableName = executableName
        self.pid = pid
    }
}

struct SpotlightAppRecord: Equatable, Sendable {
    let name: String
    let bundleIdentifier: String
    let lastUsed: Date?
    let uses: Int?
}

private struct LaunchedAppInfo: Sendable {
    let pid: pid_t
}

struct ApplicationSearchRoot: Sendable {
    let url: URL
    let maximumDepth: Int
}

struct ApplicationRootSignature: Equatable, Sendable {
    let path: String
    let exists: Bool
    let contentModificationDate: Date?
}

protocol InstalledApplicationCacheInvalidating: AnyObject, Sendable {
    func startMonitoringIfNeeded() -> Bool
    var currentGeneration: UInt64? { get }
}

final class InstalledApplicationInvalidator: InstalledApplicationCacheInvalidating, @unchecked Sendable {
    private let paths: [String]
    private let lock = NSLock()
    private var stream: InstalledApplicationEventStream?
    private var unavailable = false
    private var generation: UInt64 = 0

    init(roots: [ApplicationSearchRoot]) {
        self.paths = roots.map { root in
            root.url.standardizedFileURL.path
        }
    }

    func startMonitoringIfNeeded() -> Bool {
        lock.lock()
        if stream != nil {
            lock.unlock()
            return true
        }
        if unavailable {
            lock.unlock()
            return false
        }
        lock.unlock()

        guard !paths.isEmpty,
              let newStream = InstalledApplicationEventStream(paths: paths, latency: 1.0, eventHandler: { [weak self] flags in
                  self?.recordEvent(flags: flags)
              })
        else {
            lock.lock()
            unavailable = true
            lock.unlock()
            return false
        }

        lock.lock()
        if stream == nil, !unavailable {
            stream = newStream
        }
        lock.unlock()
        return true
    }

    var currentGeneration: UInt64? {
        lock.lock()
        defer { lock.unlock() }

        guard stream != nil else {
            return nil
        }

        return generation
    }

    private func recordEvent(flags: [FSEventStreamEventFlags]) {
        guard !flags.isEmpty else {
            return
        }

        lock.lock()
        generation &+= 1
        lock.unlock()
    }
}

final class InstalledAppCache: @unchecked Sendable {
    private static let monitoredScanAttempts = 2

    private let lock = NSLock()
    private var cachedRootSignatures: [ApplicationRootSignature]?
    private var cachedCatalog: [InstalledAppDescriptor]?
    private var cachedGeneration: UInt64?

    func catalog(
        invalidator: any InstalledApplicationCacheInvalidating,
        rootSignatures: () -> [ApplicationRootSignature],
        load: () -> [InstalledAppDescriptor]
    ) -> [InstalledAppDescriptor] {
        if invalidator.startMonitoringIfNeeded() {
            return monitoredCatalog(invalidator: invalidator, load: load)
        }

        return signatureCatalog(rootSignatures: rootSignatures(), load: load)
    }

    private func monitoredCatalog(
        invalidator: any InstalledApplicationCacheInvalidating,
        load: () -> [InstalledAppDescriptor]
    ) -> [InstalledAppDescriptor] {
        guard let generation = invalidator.currentGeneration else {
            let catalog = load()
            clearMonitoredCache()
            return catalog
        }

        lock.lock()
        if let cachedCatalog, cachedGeneration == generation {
            lock.unlock()
            if invalidator.currentGeneration == generation {
                return cachedCatalog
            }
        } else {
            lock.unlock()
        }

        var latestCatalog: [InstalledAppDescriptor] = []
        for _ in 0..<Self.monitoredScanAttempts {
            guard let generationBeforeScan = invalidator.currentGeneration else {
                let catalog = load()
                clearMonitoredCache()
                return catalog
            }

            let catalog = load()
            latestCatalog = catalog

            guard invalidator.currentGeneration == generationBeforeScan else {
                continue
            }

            lock.lock()
            cachedRootSignatures = nil
            cachedCatalog = catalog
            cachedGeneration = generationBeforeScan
            lock.unlock()
            return catalog
        }

        clearMonitoredCache()
        return latestCatalog
    }

    private func clearMonitoredCache() {
        lock.lock()
        cachedCatalog = nil
        cachedGeneration = nil
        lock.unlock()
    }

    private func signatureCatalog(
        rootSignatures: [ApplicationRootSignature],
        load: () -> [InstalledAppDescriptor]
    ) -> [InstalledAppDescriptor] {
        lock.lock()
        if let cachedCatalog, cachedRootSignatures == rootSignatures {
            lock.unlock()
            return cachedCatalog
        }
        lock.unlock()

        let catalog = load()

        lock.lock()
        cachedRootSignatures = rootSignatures
        cachedGeneration = nil
        cachedCatalog = catalog
        lock.unlock()

        return catalog
    }
}

private final class InstalledApplicationEventStream: @unchecked Sendable {
    private let stream: FSEventStreamRef
    private let queue: DispatchQueue
    private let callbackBox: InstalledApplicationEventStreamCallbackBox

    init?(
        paths: [String],
        latency: CFTimeInterval,
        eventHandler: @escaping @Sendable ([FSEventStreamEventFlags]) -> Void
    ) {
        let callbackBox = InstalledApplicationEventStreamCallbackBox(eventHandler)
        var context = FSEventStreamContext(
            version: 0,
            info: Unmanaged.passUnretained(callbackBox).toOpaque(),
            retain: nil,
            release: nil,
            copyDescription: nil
        )
        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagUseCFTypes
                | kFSEventStreamCreateFlagWatchRoot
                | kFSEventStreamCreateFlagIgnoreSelf
        )

        guard let stream = FSEventStreamCreate(
            nil,
            installedApplicationEventStreamCallback,
            &context,
            paths as CFArray,
            FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            latency,
            flags
        ) else {
            return nil
        }

        let queue = DispatchQueue(label: "com.jtwingman.installed-apps.fsevents")
        FSEventStreamSetDispatchQueue(stream, queue)
        guard FSEventStreamStart(stream) else {
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
            return nil
        }

        self.stream = stream
        self.queue = queue
        self.callbackBox = callbackBox
    }

    deinit {
        FSEventStreamStop(stream)
        FSEventStreamInvalidate(stream)
        FSEventStreamRelease(stream)
    }
}

private final class InstalledApplicationEventStreamCallbackBox: @unchecked Sendable {
    private let eventHandler: @Sendable ([FSEventStreamEventFlags]) -> Void

    init(_ eventHandler: @escaping @Sendable ([FSEventStreamEventFlags]) -> Void) {
        self.eventHandler = eventHandler
    }

    func handle(flags: [FSEventStreamEventFlags]) {
        eventHandler(flags)
    }
}

private let installedApplicationEventStreamCallback: FSEventStreamCallback = { _, callbackInfo, eventCount, _, eventFlags, _ in
    guard let callbackInfo else {
        return
    }

    let callbackBox = Unmanaged<InstalledApplicationEventStreamCallbackBox>
        .fromOpaque(callbackInfo)
        .takeUnretainedValue()
    let flags = Array(UnsafeBufferPointer(start: eventFlags, count: eventCount))
    callbackBox.handle(flags: flags)
}

enum AppDiscovery {
    private static let listAppsQuery = #"kMDItemContentType == "com.apple.application-bundle" && kMDItemFSName == "*.app""#
    private static let lastUsedDateRankingAttribute = "kMDItemLastUsedDate_Ranking"
    private static let useCountAttribute = "kMDItemUseCount"
    private static let maxRecentNonRunningApps = 10
    private static let focusStealPreventer = AppDiscoveryFocusStealPreventer()
    private static let recentAppCache = RecentAppCache()
    private static let installedAppCache = InstalledAppCache()
    private static let recentAppCacheRefreshInterval: TimeInterval = 60

    private static let standardApplicationSearchRoots: [URL] = [
        URL(fileURLWithPath: "/Applications", isDirectory: true),
        URL(fileURLWithPath: "/System/Applications", isDirectory: true),
        URL(fileURLWithPath: "/System/Library/CoreServices", isDirectory: true),
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications", isDirectory: true),
    ]

    private static let installedApplicationSearchRoots: [ApplicationSearchRoot] = [
        ApplicationSearchRoot(url: URL(fileURLWithPath: "/Applications", isDirectory: true), maximumDepth: 2),
        ApplicationSearchRoot(url: URL(fileURLWithPath: "/System/Applications", isDirectory: true), maximumDepth: 2),
        ApplicationSearchRoot(
            url: URL(fileURLWithPath: "/System/Library/CoreServices/Applications", isDirectory: true),
            maximumDepth: 1
        ),
        ApplicationSearchRoot(
            url: URL(fileURLWithPath: "/System/Library/CoreServices/Finder.app", isDirectory: true),
            maximumDepth: 1
        ),
        ApplicationSearchRoot(
            url: FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications", isDirectory: true),
            maximumDepth: 2
        ),
    ]
    private static let installedApplicationInvalidator = InstalledApplicationInvalidator(
        roots: installedApplicationSearchRoots
    )

    private static var launchSearchRootPaths: [String] {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        return [
            "/Applications",
            "/System/Applications",
            "/System/Applications/Utilities",
            "/Applications/Utilities",
            "\(home)/Applications",
            "\(home)/Applications/Chrome Apps.localized",
        ]
    }

    static var usageDateFormatter: DateFormatter {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter
    }

    static func listCatalog() -> [ListedAppDescriptor] {
        let running = userFacingRunningApps()
        let runningBundleIdentifiers = Set(running.compactMap { descriptor in
            listedBundleIdentifier(for: descriptor)?.lowercased()
        })
        let frontmostBundleIdentifier = NSWorkspace.shared.frontmostApplication?.bundleIdentifier
        let recentRecords = recentAppCache.records(
            cutoffDate: recentUsageCutoff(),
            runningBundleIdentifiers: runningBundleIdentifiers
        )

        return catalog(
            running: running.map(appRecord(from:)),
            recent: recentRecords,
            frontmostBundleIdentifier: frontmostBundleIdentifier
        )
    }

    static func listInstalledCatalog() -> [InstalledAppDescriptor] {
        let fileManager = FileManager.default
        return installedAppCache.catalog(
            invalidator: installedApplicationInvalidator,
            rootSignatures: {
                installedApplicationRootSignatures(fileManager: fileManager)
            },
            load: {
                loadInstalledCatalog(fileManager: fileManager)
            }
        )
    }

    private static func loadInstalledCatalog(fileManager: FileManager) -> [InstalledAppDescriptor] {
        installedCatalog(appURLs: installedApplicationURLs(fileManager: fileManager))
    }

    static func installedCatalog(appURLs: [URL]) -> [InstalledAppDescriptor] {
        var entriesByBundle: [String: InstalledAppDescriptor] = [:]

        for appURL in appURLs {
            guard let bundleInfo = ApplicationBundleInfo(url: appURL), bundleInfo.isUserFacing else {
                continue
            }

            let key = bundleInfo.bundleIdentifier.lowercased()
            guard entriesByBundle[key] == nil else {
                continue
            }

            entriesByBundle[key] = InstalledAppDescriptor(
                name: bundleInfo.displayName,
                bundleIdentifier: bundleInfo.bundleIdentifier
            )
        }

        return entriesByBundle.values.sorted { lhs, rhs in
            let nameComparison = lhs.name.localizedCaseInsensitiveCompare(rhs.name)
            if nameComparison != .orderedSame {
                return nameComparison == .orderedAscending
            }

            return lhs.bundleIdentifier.localizedCaseInsensitiveCompare(rhs.bundleIdentifier) == .orderedAscending
        }
    }

    static func catalog(
        running: [AppDiscoveryRecord],
        recent: [SpotlightAppRecord],
        frontmostBundleIdentifier: String?,
        maxRecentNonRunningApps: Int = maxRecentNonRunningApps
    ) -> [ListedAppDescriptor] {
        let frontmostKey = frontmostBundleIdentifier?.lowercased()
        let runningByBundle = running.reduce(into: [String: AppDiscoveryRecord]()) { result, record in
            guard let bundleIdentifier = listedBundleIdentifier(for: record) else {
                return
            }

            let key = bundleIdentifier.lowercased()
            if result[key] == nil {
                result[key] = record
            }
        }

        var entriesByBundle: [String: ListedAppDescriptor] = [:]

        for record in recent {
            let key = record.bundleIdentifier.lowercased()
            let runningRecord = runningByBundle[key]
            entriesByBundle[key] = ListedAppDescriptor(
                name: runningRecord?.name ?? record.name,
                bundleIdentifier: record.bundleIdentifier,
                isRunning: runningRecord != nil,
                isFrontmost: key == frontmostKey,
                lastUsed: record.lastUsed,
                uses: record.uses
            )
        }

        var listedRunningBundles = Set<String>()
        for record in running {
            guard let bundleIdentifier = listedBundleIdentifier(for: record) else {
                continue
            }

            let key = bundleIdentifier.lowercased()
            guard listedRunningBundles.insert(key).inserted else {
                continue
            }

            let existing = entriesByBundle[key]
            entriesByBundle[key] = ListedAppDescriptor(
                name: record.name,
                bundleIdentifier: bundleIdentifier,
                isRunning: true,
                isFrontmost: key == frontmostKey,
                lastUsed: existing?.lastUsed,
                uses: existing?.uses
            )
        }

        let sorted = entriesByBundle.values.sorted(by: compareListedApps)
        let runningEntries = sorted.filter(\.isRunning)
        let recentEntries = sorted.filter { !$0.isRunning }.prefix(maxRecentNonRunningApps)
        return runningEntries + recentEntries
    }

    static func runningApps() -> [RunningAppDescriptor] {
        NSWorkspace.shared.runningApplications
            .filter(isUserFacingRunningApp)
            .sorted { lhs, rhs in
                if lhs.isActive != rhs.isActive {
                    return lhs.isActive && !rhs.isActive
                }

                return appName(lhs).localizedCaseInsensitiveCompare(appName(rhs)) == .orderedAscending
            }
            .map { app in
                RunningAppDescriptor(
                    name: appName(app),
                    bundleIdentifier: app.bundleIdentifier,
                    pid: app.processIdentifier,
                    runningApplication: app
                )
            }
    }

    @available(*, unavailable, message: "Use resolveRunningApp(_:) for running-only resolution, or resolveOrLaunchInBackground(_:) for background launch.")
    static func resolve(_ query: String) throws -> RunningAppDescriptor {
        fatalError("Unavailable. Use resolveRunningApp(_:) or resolveOrLaunchInBackground(_:).")
    }

    static func resolveRunningApp(_ query: String) throws -> RunningAppDescriptor {
        let normalizedQuery = try normalizedAppQuery(query)

        if let bundleIdentifier = blockedBundleIdentifier(forQuery: normalizedQuery) {
            throw AppSafetyPolicy.permissionDenied(bundleIdentifier: bundleIdentifier)
        }

        if let match = resolvedRunningApp(in: runningApps(), matching: normalizedQuery) {
            return match
        }

        throw ComputerUseError.appNotFound(normalizedQuery)
    }

    static func resolveOrLaunchInBackground(_ query: String) async throws -> RunningAppDescriptor {
        let normalizedQuery = try normalizedAppQuery(query)
        var descriptors = runningApps()
        var launchTarget: (appURL: URL, bundleIdentifier: String?)?

        func resolvedLaunchTarget() throws -> (appURL: URL, bundleIdentifier: String?) {
            if let launchTarget {
                return launchTarget
            }

            let appURL = try applicationURL(for: normalizedQuery)
            let target = (appURL: appURL, bundleIdentifier: Bundle(url: appURL)?.bundleIdentifier)
            launchTarget = target
            return target
        }

        let record = try await resolveOrLaunchRecord(
            normalizedQuery,
            initialRecords: descriptors.map(appRecord(from:)),
            launchedBundleIdentifier: {
                try resolvedLaunchTarget().bundleIdentifier
            },
            currentRecords: {
                descriptors = runningApps()
                return descriptors.map(appRecord(from:))
            },
            launch: {
                let target = try resolvedLaunchTarget()
                let launched = try await launchApplicationInBackground(
                    at: target.appURL,
                    requestedBundleIdentifier: isBundleIdentifierQuery(normalizedQuery) ? normalizedQuery : target.bundleIdentifier
                )
                return launched.pid
            },
            sleep: {
                try? await Task.sleep(nanoseconds: 250_000_000)
            }
        )

        if let descriptor = descriptors.first(where: { $0.pid == record.pid }) {
            return descriptor
        }

        throw ComputerUseError.appNotFound(normalizedQuery)
    }

    static func compareListedApps(_ lhs: ListedAppDescriptor, _ rhs: ListedAppDescriptor) -> Bool {
        if lhs.isFrontmost != rhs.isFrontmost {
            return lhs.isFrontmost && !rhs.isFrontmost
        }

        if lhs.isRunning != rhs.isRunning {
            return lhs.isRunning && !rhs.isRunning
        }

        let lhsHasUsage = lhs.lastUsed != nil
        let rhsHasUsage = rhs.lastUsed != nil
        if lhsHasUsage != rhsHasUsage {
            return lhsHasUsage && !rhsHasUsage
        }

        let calendar = Calendar(identifier: .gregorian)
        if let lhsLast = lhs.lastUsed, let rhsLast = rhs.lastUsed {
            let lhsDay = calendar.startOfDay(for: lhsLast)
            let rhsDay = calendar.startOfDay(for: rhsLast)
            if lhsDay != rhsDay {
                return lhsDay > rhsDay
            }
        }

        if let lhsUses = lhs.uses, let rhsUses = rhs.uses, lhsUses != rhsUses {
            return lhsUses > rhsUses
        }

        return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
    }

    static func recentUsageCutoff(referenceDate: Date = Date()) -> Date {
        let calendar = Calendar(identifier: .gregorian)
        let startOfToday = calendar.startOfDay(for: referenceDate)
        return calendar.date(byAdding: .day, value: -13, to: startOfToday) ?? startOfToday
    }

    static func isBundleIdentifierQuery(_ query: String) -> Bool {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.contains(".")
            && !trimmed.contains("/")
            && !trimmed.contains("://")
            && !hasAppSuffix(trimmed)
    }

    static func stripAppSuffix(from value: String) -> String {
        if hasAppSuffix(value) {
            return String(value.dropLast(4))
        }

        return value
    }

    private static func hasAppSuffix(_ value: String) -> Bool {
        let suffixStart = value.index(value.endIndex, offsetBy: -min(4, value.count))
        return value.range(
            of: ".app",
            options: [.caseInsensitive, .anchored],
            range: suffixStart..<value.endIndex
        ) != nil
    }

    private static func normalizedAppQuery(_ query: String) throws -> String {
        let normalized = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !normalized.isEmpty else {
            throw ComputerUseError.invalidArguments("Missing app name or bundle identifier.")
        }
        return normalized
    }

    static func resolvedRunningRecord(in records: [AppDiscoveryRecord], matching query: String) -> AppDiscoveryRecord? {
        if isBundleIdentifierQuery(query) {
            return records.first(where: { record in
                record.bundleIdentifier?.caseInsensitiveCompare(query) == .orderedSame
            })
        }

        return records.first(where: { record in
            guard !AppSafetyPolicy.isBlocked(bundleIdentifier: record.bundleIdentifier) else {
                return false
            }

            return record.name.caseInsensitiveCompare(query) == .orderedSame
                || record.executableName?.caseInsensitiveCompare(query) == .orderedSame
        })
    }

    static func resolveOrLaunchRecord(
        _ query: String,
        initialRecords: [AppDiscoveryRecord],
        launchedBundleIdentifier: () throws -> String?,
        currentRecords: () async -> [AppDiscoveryRecord],
        launch: () async throws -> pid_t,
        sleep: () async -> Void = {}
    ) async throws -> AppDiscoveryRecord {
        let normalizedQuery = try normalizedAppQuery(query)

        if let bundleIdentifier = blockedBundleIdentifier(forQuery: normalizedQuery) {
            throw AppSafetyPolicy.permissionDenied(bundleIdentifier: bundleIdentifier)
        }

        if let match = resolvedRunningRecord(in: initialRecords, matching: normalizedQuery) {
            return match
        }

        let targetBundleIdentifier = try launchedBundleIdentifier()
        if AppSafetyPolicy.isBlocked(bundleIdentifier: targetBundleIdentifier) {
            throw AppSafetyPolicy.permissionDenied(bundleIdentifier: targetBundleIdentifier ?? normalizedQuery)
        }

        let launchedPid = try await launch()
        for _ in 0..<20 {
            let records = await currentRecords()
            if let byPid = records.first(where: { $0.pid == launchedPid }) {
                return byPid
            }
            if let byQuery = resolvedRunningRecord(in: records, matching: normalizedQuery) {
                return byQuery
            }

            await sleep()
        }

        throw ComputerUseError.appNotFound(normalizedQuery)
    }

    private static func resolvedRunningApp(in descriptors: [RunningAppDescriptor], matching query: String) -> RunningAppDescriptor? {
        let records = descriptors.map(appRecord(from:))
        guard let record = resolvedRunningRecord(in: records, matching: query) else {
            return nil
        }

        return descriptors.first(where: { $0.pid == record.pid })
    }

    private static func userFacingRunningApps() -> [RunningAppDescriptor] {
        var seen: Set<String> = []
        var descriptors: [RunningAppDescriptor] = []

        for descriptor in runningApps() {
            guard let bundleIdentifier = listedBundleIdentifier(for: descriptor) else {
                continue
            }

            let key = bundleIdentifier.lowercased()
            guard seen.insert(key).inserted else {
                continue
            }

            descriptors.append(descriptor)
        }

        return descriptors
    }

    private static func listedBundleIdentifier(for descriptor: RunningAppDescriptor) -> String? {
        listedBundleIdentifier(for: appRecord(from: descriptor))
    }

    private static func listedBundleIdentifier(for record: AppDiscoveryRecord) -> String? {
        guard let bundleIdentifier = record.bundleIdentifier, !bundleIdentifier.isEmpty else {
            return nil
        }

        return bundleIdentifier
    }

    private static func appRecord(from descriptor: RunningAppDescriptor) -> AppDiscoveryRecord {
        AppDiscoveryRecord(
            name: descriptor.name,
            bundleIdentifier: descriptor.bundleIdentifier,
            executableName: descriptor.runningApplication.executableURL?.deletingPathExtension().lastPathComponent,
            pid: descriptor.pid
        )
    }

    private static func installedApplicationURLs(fileManager: FileManager) -> [URL] {
        installedApplicationURLs(fileManager: fileManager, roots: installedApplicationSearchRoots)
    }

    static func installedApplicationURLs(fileManager: FileManager, roots: [ApplicationSearchRoot]) -> [URL] {
        var urls: [URL] = []
        var seenPaths: Set<String> = []

        for root in roots where fileManager.fileExists(atPath: root.url.path) {
            if root.url.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                appendInstalledApplicationURL(root.url, seenPaths: &seenPaths, urls: &urls)
                continue
            }

            collectInstalledApplicationURLs(
                in: root.url,
                remainingDepth: root.maximumDepth,
                fileManager: fileManager,
                seenPaths: &seenPaths,
                urls: &urls
            )
        }

        return urls
    }

    private static func installedApplicationRootSignatures(fileManager: FileManager) -> [ApplicationRootSignature] {
        installedApplicationRootSignatures(fileManager: fileManager, roots: installedApplicationSearchRoots)
    }

    static func installedApplicationRootSignatures(
        fileManager: FileManager,
        roots: [ApplicationSearchRoot]
    ) -> [ApplicationRootSignature] {
        var signatures: [ApplicationRootSignature] = []
        var seenPaths: Set<String> = []

        for root in roots {
            appendInstalledApplicationSignature(root.url, fileManager: fileManager, seenPaths: &seenPaths, signatures: &signatures)
            guard fileManager.fileExists(atPath: root.url.path) else {
                continue
            }

            if root.url.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                appendInstalledApplicationInfoSignature(
                    root.url,
                    fileManager: fileManager,
                    seenPaths: &seenPaths,
                    signatures: &signatures
                )
                continue
            }

            collectInstalledApplicationSignatures(
                in: root.url,
                remainingDepth: root.maximumDepth,
                fileManager: fileManager,
                seenPaths: &seenPaths,
                signatures: &signatures
            )
        }

        return signatures
    }

    private static func collectInstalledApplicationURLs(
        in directoryURL: URL,
        remainingDepth: Int,
        fileManager: FileManager,
        seenPaths: inout Set<String>,
        urls: inout [URL]
    ) {
        guard remainingDepth > 0 else {
            return
        }

        let resourceKeys: [URLResourceKey] = [.isDirectoryKey]
        guard let contents = try? fileManager.contentsOfDirectory(
            at: directoryURL,
            includingPropertiesForKeys: resourceKeys,
            options: []
        ) else {
            return
        }

        for url in contents {
            if url.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                appendInstalledApplicationURL(url, seenPaths: &seenPaths, urls: &urls)
                continue
            }

            guard remainingDepth > 1 else {
                continue
            }

            guard (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true else {
                continue
            }

            collectInstalledApplicationURLs(
                in: url,
                remainingDepth: remainingDepth - 1,
                fileManager: fileManager,
                seenPaths: &seenPaths,
                urls: &urls
            )
        }
    }

    private static func appendInstalledApplicationURL(
        _ url: URL,
        seenPaths: inout Set<String>,
        urls: inout [URL]
    ) {
        let path = url.standardizedFileURL.path.lowercased()
        guard seenPaths.insert(path).inserted else {
            return
        }

        urls.append(url)
    }

    private static func collectInstalledApplicationSignatures(
        in directoryURL: URL,
        remainingDepth: Int,
        fileManager: FileManager,
        seenPaths: inout Set<String>,
        signatures: inout [ApplicationRootSignature]
    ) {
        guard remainingDepth > 0 else {
            return
        }

        guard let contents = try? fileManager.contentsOfDirectory(
            at: directoryURL,
            includingPropertiesForKeys: [.isDirectoryKey, .contentModificationDateKey],
            options: []
        ) else {
            return
        }

        for url in contents.sorted(by: { lhs, rhs in
            lhs.standardizedFileURL.path.localizedCaseInsensitiveCompare(rhs.standardizedFileURL.path) == .orderedAscending
        }) {
            if url.pathExtension.caseInsensitiveCompare("app") == .orderedSame {
                appendInstalledApplicationSignature(url, fileManager: fileManager, seenPaths: &seenPaths, signatures: &signatures)
                appendInstalledApplicationInfoSignature(
                    url,
                    fileManager: fileManager,
                    seenPaths: &seenPaths,
                    signatures: &signatures
                )
                continue
            }

            guard (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true else {
                continue
            }
            appendInstalledApplicationSignature(url, fileManager: fileManager, seenPaths: &seenPaths, signatures: &signatures)

            guard remainingDepth > 1 else {
                continue
            }

            collectInstalledApplicationSignatures(
                in: url,
                remainingDepth: remainingDepth - 1,
                fileManager: fileManager,
                seenPaths: &seenPaths,
                signatures: &signatures
            )
        }
    }

    private static func appendInstalledApplicationInfoSignature(
        _ appURL: URL,
        fileManager: FileManager,
        seenPaths: inout Set<String>,
        signatures: inout [ApplicationRootSignature]
    ) {
        appendInstalledApplicationSignature(
            appURL.appendingPathComponent("Contents/Info.plist"),
            fileManager: fileManager,
            seenPaths: &seenPaths,
            signatures: &signatures
        )
    }

    private static func appendInstalledApplicationSignature(
        _ url: URL,
        fileManager: FileManager,
        seenPaths: inout Set<String>,
        signatures: inout [ApplicationRootSignature]
    ) {
        let standardizedURL = url.standardizedFileURL
        let path = standardizedURL.path
        guard seenPaths.insert(path.lowercased()).inserted else {
            return
        }

        let exists = fileManager.fileExists(atPath: path)
        let resourceValues = try? standardizedURL.resourceValues(forKeys: [.contentModificationDateKey])
        signatures.append(ApplicationRootSignature(
            path: path,
            exists: exists,
            contentModificationDate: resourceValues?.contentModificationDate
        ))
    }

    private static func applicationURL(for query: String) throws -> URL {
        if isBundleIdentifierQuery(query) {
            if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: query) {
                return url
            }
            throw ComputerUseError.appNotFound(query)
        }

        guard let url = applicationURL(named: query) else {
            throw ComputerUseError.appNotFound(query)
        }

        return url
    }

    private static func applicationURL(named name: String) -> URL? {
        let appName = name.hasSuffix(".app") ? name : "\(name).app"

        for root in launchSearchRootPaths {
            let path = "\(root)/\(appName)"
            if FileManager.default.fileExists(atPath: path) {
                return URL(fileURLWithPath: path)
            }
        }

        if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: name) {
            return url
        }

        let needle = stripAppSuffix(from: name).lowercased()

        for app in NSWorkspace.shared.runningApplications {
            guard let url = app.bundleURL else {
                continue
            }
            if app.localizedName?.lowercased() == needle {
                return url
            }
        }

        let fileManager = FileManager.default
        for root in launchSearchRootPaths {
            guard let children = try? fileManager.contentsOfDirectory(atPath: root) else {
                continue
            }

            for child in children where child.hasSuffix(".app") {
                let path = "\(root)/\(child)"
                guard let bundle = Bundle(path: path) else {
                    continue
                }

                let displayName = bundleDisplayName(bundle)
                    ?? URL(fileURLWithPath: path).deletingPathExtension().lastPathComponent
                if displayName.lowercased() == needle {
                    return URL(fileURLWithPath: path)
                }

                let stem = URL(fileURLWithPath: path).deletingPathExtension().lastPathComponent
                if stem.lowercased() == needle {
                    return URL(fileURLWithPath: path)
                }
            }
        }

        return nil
    }

    private static func launchApplicationInBackground(
        at appURL: URL,
        requestedBundleIdentifier: String?
    ) async throws -> LaunchedAppInfo {
        let priorFrontmost = await MainActor.run {
            NSWorkspace.shared.frontmostApplication
        }

        let placeholderLease: AppDiscoverySuppressionLease?
        if let priorFrontmost {
            placeholderLease = await focusStealPreventer.leaseSuppression(
                targetPid: 0,
                restoreTo: priorFrontmost
            )
        } else {
            placeholderLease = nil
        }

        do {
            let info = try await openApplicationInBackground(
                at: appURL,
                requestedBundleIdentifier: requestedBundleIdentifier
            )

            if let runningApp = NSRunningApplication(processIdentifier: info.pid) {
                runningApp.unhide()
            }

            let shouldSuppress = priorFrontmost != nil
                && priorFrontmost?.processIdentifier != info.pid
            if shouldSuppress, let priorFrontmost {
                await focusStealPreventer.withSuppression(
                    targetPid: info.pid,
                    restoreTo: priorFrontmost
                ) {
                    await placeholderLease?.release()
                    try? await Task.sleep(nanoseconds: 500_000_000)
                }

                let frontmostNow = await MainActor.run {
                    NSWorkspace.shared.frontmostApplication
                }
                if frontmostNow?.processIdentifier == info.pid {
                    await MainActor.run {
                        _ = priorFrontmost.activate(options: [])
                    }
                }
            } else {
                await placeholderLease?.release()
            }

            return info
        } catch {
            await placeholderLease?.release()
            throw error
        }
    }

    private static func openApplicationInBackground(
        at appURL: URL,
        requestedBundleIdentifier: String?
    ) async throws -> LaunchedAppInfo {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = false
        configuration.addsToRecentItems = false
        configuration.createsNewApplicationInstance = false

        if let bundleIdentifier = Bundle(url: appURL)?.bundleIdentifier ?? requestedBundleIdentifier {
            configuration.appleEvent = openApplicationAppleEvent(bundleIdentifier: bundleIdentifier)
        }

        return try await withCheckedThrowingContinuation { continuation in
            NSWorkspace.shared.open(appURL, configuration: configuration) { app, error in
                resumeLaunchContinuation(continuation, app: app, error: error)
            }
        }
    }

    private static func resumeLaunchContinuation(
        _ continuation: CheckedContinuation<LaunchedAppInfo, Error>,
        app: NSRunningApplication?,
        error: Error?
    ) {
        if let error {
            continuation.resume(throwing: ComputerUseError.stateUnavailable("Launch failed: \(error.localizedDescription)"))
            return
        }

        guard let app else {
            continuation.resume(throwing: ComputerUseError.stateUnavailable("Launch failed: no app returned by LaunchServices."))
            return
        }

        continuation.resume(returning: LaunchedAppInfo(
            pid: app.processIdentifier
        ))
    }

    private static func openApplicationAppleEvent(bundleIdentifier: String) -> NSAppleEventDescriptor {
        let target = NSAppleEventDescriptor(bundleIdentifier: bundleIdentifier)
        return NSAppleEventDescriptor(
            eventClass: AEEventClass(kCoreEventClass),
            eventID: AEEventID(kAEOpenApplication),
            targetDescriptor: target,
            returnID: AEReturnID(kAutoGenerateReturnID),
            transactionID: AETransactionID(kAnyTransactionID)
        )
    }

    private static func blockedBundleIdentifier(forQuery query: String) -> String? {
        guard isBundleIdentifierQuery(query), AppSafetyPolicy.isBlocked(bundleIdentifier: query) else {
            return nil
        }

        return query
    }

    static func isUserFacingRunningApp(isTerminated: Bool, activationPolicy: NSApplication.ActivationPolicy) -> Bool {
        !isTerminated && activationPolicy == .regular
    }

    private static func isUserFacingRunningApp(_ app: NSRunningApplication) -> Bool {
        isUserFacingRunningApp(isTerminated: app.isTerminated, activationPolicy: app.activationPolicy)
    }

    private static func bundleDisplayName(_ bundle: Bundle?) -> String? {
        guard let bundle else {
            return nil
        }

        let displayName = bundle.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
        let bundleName = bundle.object(forInfoDictionaryKey: kCFBundleNameKey as String) as? String
        return displayName ?? bundleName
    }

    static func appName(_ app: NSRunningApplication) -> String {
        app.localizedName
            ?? bundleDisplayName(Bundle(url: app.bundleURL ?? URL(fileURLWithPath: "/")))
            ?? app.bundleURL?.deletingPathExtension().lastPathComponent
            ?? app.executableURL?.lastPathComponent
            ?? "pid-\(app.processIdentifier)"
    }

    typealias RecentAppLoader = @Sendable (
        _ cutoffDate: Date,
        _ runningBundleIdentifiers: Set<String>,
        _ nonRunningLimit: Int?
    ) -> [SpotlightAppRecord]

    typealias RecentAppRefreshScheduler = @Sendable (_ work: @escaping @Sendable () -> Void) -> Void

    final class RecentAppCache: @unchecked Sendable {
        private let lock = NSLock()
        private let loadRecords: RecentAppLoader
        private let scheduleRefresh: RecentAppRefreshScheduler
        private let now: @Sendable () -> Date
        private var cachedRecords: [SpotlightAppRecord]?
        private var cachedCutoffDate: Date?
        private var coveredRunningBundleIdentifiers: Set<String> = []
        private var refreshedAt: Date?
        private var isRefreshing = false

        init(
            loadRecords: @escaping RecentAppLoader = SpotlightAppIndex.recentApps,
            scheduleRefresh: @escaping RecentAppRefreshScheduler = { work in
                DispatchQueue.global(qos: .utility).async(execute: work)
            },
            now: @escaping @Sendable () -> Date = { Date() }
        ) {
            self.loadRecords = loadRecords
            self.scheduleRefresh = scheduleRefresh
            self.now = now
        }

        func records(cutoffDate: Date, runningBundleIdentifiers: Set<String>) -> [SpotlightAppRecord] {
            let normalizedRunningBundleIdentifiers = Set(runningBundleIdentifiers.map { $0.lowercased() })
            let referenceDate = now()

            lock.lock()
            if let cachedRecords {
                let shouldRefresh = cachedCutoffDate != cutoffDate
                    || isStale(referenceDate: referenceDate)
                    || !normalizedRunningBundleIdentifiers.isSubset(of: coveredRunningBundleIdentifiers)
                lock.unlock()

                if shouldRefresh {
                    refreshInBackground(
                        cutoffDate: cutoffDate,
                        runningBundleIdentifiers: normalizedRunningBundleIdentifiers
                    )
                }

                return cachedRecords
            }
            lock.unlock()

            let records = loadRecords(cutoffDate, normalizedRunningBundleIdentifiers, maxRecentNonRunningApps)
            store(
                records: records,
                cutoffDate: cutoffDate,
                runningBundleIdentifiers: normalizedRunningBundleIdentifiers
            )
            return records
        }

        private func isStale(referenceDate: Date) -> Bool {
            guard let refreshedAt else {
                return true
            }

            return referenceDate.timeIntervalSince(refreshedAt) >= recentAppCacheRefreshInterval
        }

        private func refreshInBackground(cutoffDate: Date, runningBundleIdentifiers: Set<String>) {
            guard beginRefresh() else {
                return
            }

            scheduleRefresh {
                let records = self.loadRecords(cutoffDate, runningBundleIdentifiers, maxRecentNonRunningApps)
                self.store(
                    records: records,
                    cutoffDate: cutoffDate,
                    runningBundleIdentifiers: runningBundleIdentifiers
                )
            }
        }

        private func beginRefresh() -> Bool {
            lock.lock()
            defer { lock.unlock() }

            guard !isRefreshing else {
                return false
            }

            isRefreshing = true
            return true
        }

        private func store(
            records: [SpotlightAppRecord],
            cutoffDate: Date,
            runningBundleIdentifiers: Set<String>
        ) {
            lock.lock()
            cachedRecords = records
            cachedCutoffDate = cutoffDate
            coveredRunningBundleIdentifiers = runningBundleIdentifiers
            refreshedAt = Date()
            isRefreshing = false
            lock.unlock()
        }
    }

    private enum SpotlightAppIndex {
        @Sendable static func recentApps(
            cutoffDate: Date,
            runningBundleIdentifiers: Set<String> = [],
            nonRunningLimit: Int? = nil
        ) -> [SpotlightAppRecord] {
            let sortingAttributes = [
                lastUsedDateRankingAttribute as CFString,
                useCountAttribute as CFString,
            ] as CFArray

            guard let query = MDQueryCreate(
                kCFAllocatorDefault,
                listAppsQuery as CFString,
                nil,
                sortingAttributes
            ) else {
                return []
            }

            MDQuerySetSearchScope(query, standardSearchScopes() as CFArray, 0)
            MDQuerySetSortOptionFlagsForAttribute(query, lastUsedDateRankingAttribute as CFString, kMDQueryReverseSortOrderFlag.rawValue)
            MDQuerySetSortOptionFlagsForAttribute(query, useCountAttribute as CFString, kMDQueryReverseSortOrderFlag.rawValue)

            guard MDQueryExecute(query, CFOptionFlags(kMDQuerySynchronous.rawValue)) else {
                return []
            }

            var seen: Set<String> = []
            var records: [SpotlightAppRecord] = []
            var remainingRunningBundleIdentifiers = runningBundleIdentifiers
            var nonRunningRecordCount = 0
            var oldestRequiredNonRunningDay: Date?
            let calendar = Calendar(identifier: .gregorian)

            for index in 0..<MDQueryGetResultCount(query) {
                guard let rawResult = MDQueryGetResultAtIndex(query, index) else {
                    continue
                }

                let item = unsafeBitCast(rawResult, to: MDItem.self)
                guard
                    let bundleIdentifier = stringAttribute(kMDItemCFBundleIdentifier, item: item),
                    !bundleIdentifier.isEmpty
                else {
                    continue
                }

                let key = bundleIdentifier.lowercased()
                guard seen.insert(key).inserted else {
                    continue
                }

                let lastUsed = dateAttribute(lastUsedDateRankingAttribute as CFString, item: item)
                    ?? dateAttribute(kMDItemLastUsedDate, item: item)
                guard let lastUsed else {
                    continue
                }

                if lastUsed < cutoffDate {
                    if nonRunningLimit != nil {
                        break
                    }

                    continue
                }

                let isRunningBundle = runningBundleIdentifiers.contains(key)
                let lastUsedDay = calendar.startOfDay(for: lastUsed)
                if let nonRunningLimit,
                   !isRunningBundle,
                   nonRunningRecordCount >= nonRunningLimit,
                   let oldestRequiredNonRunningDay,
                   lastUsedDay < oldestRequiredNonRunningDay
                {
                    if remainingRunningBundleIdentifiers.isEmpty {
                        break
                    }

                    continue
                }

                guard let path = stringAttribute(kMDItemPath, item: item) else {
                    continue
                }

                let appURL = URL(fileURLWithPath: path)
                let bundle = Bundle(url: appURL)
                if bundle?.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true {
                    continue
                }
                if bundle?.object(forInfoDictionaryKey: "LSUIElement") as? Bool == true {
                    continue
                }

                let uses = numberAttribute(useCountAttribute as CFString, item: item)?.intValue
                let displayName = bundleDisplayName(bundle)
                    ?? stringAttribute(kMDItemDisplayName, item: item).map(stripAppSuffix(from:))
                    ?? stripAppSuffix(from: appURL.lastPathComponent)

                records.append(
                    SpotlightAppRecord(
                        name: displayName,
                        bundleIdentifier: bundleIdentifier,
                        lastUsed: lastUsed,
                        uses: uses
                    )
                )

                if isRunningBundle {
                    remainingRunningBundleIdentifiers.remove(key)
                } else if let nonRunningLimit {
                    nonRunningRecordCount += 1
                    if nonRunningRecordCount == nonRunningLimit {
                        oldestRequiredNonRunningDay = lastUsedDay
                    }
                }
            }

            return records
        }

        private static func standardSearchScopes() -> [CFString] {
            var scopes: [String] = []
            var seen = Set<String>()

            for root in standardApplicationSearchRoots {
                let path = root.path
                if FileManager.default.fileExists(atPath: path), seen.insert(path).inserted {
                    scopes.append(path)
                }
            }

            return scopes as [CFString]
        }

        private static func stringAttribute(_ name: CFString, item: MDItem) -> String? {
            MDItemCopyAttribute(item, name) as? String
        }

        private static func numberAttribute(_ name: CFString, item: MDItem) -> NSNumber? {
            MDItemCopyAttribute(item, name) as? NSNumber
        }

        private static func dateAttribute(_ name: CFString, item: MDItem) -> Date? {
            MDItemCopyAttribute(item, name) as? Date
        }
    }

    private struct ApplicationBundleInfo {
        let bundleIdentifier: String
        let displayName: String

        private let infoDictionary: [String: Any]

        init?(url: URL) {
            let infoPlistURL = url.appendingPathComponent("Contents/Info.plist")
            guard let data = try? Data(contentsOf: infoPlistURL) else {
                return nil
            }

            guard let infoDictionary = try? PropertyListSerialization.propertyList(
                from: data,
                options: [],
                format: nil
            ) as? [String: Any] else {
                return nil
            }

            guard let bundleIdentifier = infoDictionary["CFBundleIdentifier"] as? String, !bundleIdentifier.isEmpty else {
                return nil
            }

            self.bundleIdentifier = bundleIdentifier
            self.displayName = AppDiscovery.bundleDisplayName(Bundle(url: url))
                ?? (infoDictionary["CFBundleDisplayName"] as? String)
                ?? (infoDictionary[kCFBundleNameKey as String] as? String)
                ?? stripAppSuffix(from: url.lastPathComponent)
            self.infoDictionary = infoDictionary
        }

        var isUserFacing: Bool {
            if boolValue(for: "LSBackgroundOnly") {
                return false
            }

            return !looksLikeSupportApplication
        }

        private var looksLikeSupportApplication: Bool {
            let normalizedName = displayName.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let normalizedBundleIdentifier = bundleIdentifier.lowercased()

            if Self.lowValueSystemUtilityBundleIdentifiers.contains(normalizedBundleIdentifier) {
                return true
            }

            if normalizedName.isEmpty || normalizedName == "python" {
                return true
            }

            if normalizedName.hasPrefix("uninstall ")
                || normalizedName.hasSuffix(" uninstaller")
                || normalizedName.contains(" uninstaller ")
                || normalizedName.contains(" socket filter")
            {
                return true
            }

            return normalizedBundleIdentifier.hasSuffix(".uninstaller")
                || normalizedBundleIdentifier.contains(".socket")
        }

        private static let lowValueSystemUtilityBundleIdentifiers: Set<String> = [
            "com.apple.apps.launcher",
            "com.apple.expansionslotutility",
            "com.apple.exposelauncher",
            "com.apple.folderactionssetup",
            "com.apple.ipainstaller",
            "com.apple.ticket-viewer",
        ]

        private func boolValue(for key: String) -> Bool {
            switch infoDictionary[key] {
            case let value as Bool:
                return value
            case let value as NSNumber:
                return value.boolValue
            case let value as String:
                return ["1", "true", "yes"].contains(value.lowercased())
            default:
                return false
            }
        }
    }
}

private struct AppDiscoverySuppressionHandle: Sendable, Hashable {
    fileprivate let id: UUID

    fileprivate init() {
        self.id = UUID()
    }
}

private final class AppDiscoverySuppressionLease: @unchecked Sendable {
    private let preventer: AppDiscoveryFocusStealPreventer
    private let handle: AppDiscoverySuppressionHandle
    private let releasedFlag = OSAllocatedUnfairLock(initialState: false)

    fileprivate init(preventer: AppDiscoveryFocusStealPreventer, handle: AppDiscoverySuppressionHandle) {
        self.preventer = preventer
        self.handle = handle
    }

    func release() async {
        let alreadyReleased = releasedFlag.withLock { released in
            let prior = released
            released = true
            return prior
        }
        if alreadyReleased {
            return
        }

        await preventer.endSuppression(handle)
    }

    deinit {
        let alreadyReleased = releasedFlag.withLock { released in
            let prior = released
            released = true
            return prior
        }
        if alreadyReleased {
            return
        }

        let preventer = self.preventer
        let handle = self.handle
        Task.detached {
            await preventer.endSuppression(handle)
        }
    }
}

private actor AppDiscoveryFocusStealPreventer {
    private static let suppressionDelayNs: UInt64 = 0
    private static let maxLifetimeNs: UInt64 = 5_000_000_000
    private static let janitorIntervalNs: UInt64 = 1_000_000_000

    private let dispatcher = AppDiscoveryFocusDispatcher(
        suppressionDelayNs: suppressionDelayNs,
        maxLifetimeNs: maxLifetimeNs
    )
    private var janitorTask: Task<Void, Never>?

    @discardableResult
    func withSuppression<T: Sendable>(
        targetPid: pid_t,
        restoreTo: NSRunningApplication,
        body: @Sendable () async throws -> T
    ) async rethrows -> T {
        let handle = dispatcher.add(targetPid: targetPid, restoreTo: restoreTo)
        startJanitorIfNeeded()
        do {
            let result = try await body()
            await endSuppression(handle)
            return result
        } catch {
            await endSuppression(handle)
            throw error
        }
    }

    func leaseSuppression(
        targetPid: pid_t,
        restoreTo: NSRunningApplication
    ) -> AppDiscoverySuppressionLease {
        let handle = dispatcher.add(targetPid: targetPid, restoreTo: restoreTo)
        startJanitorIfNeeded()
        return AppDiscoverySuppressionLease(preventer: self, handle: handle)
    }

    fileprivate func endSuppression(_ handle: AppDiscoverySuppressionHandle) async {
        let pending = dispatcher.remove(handle: handle)
        for task in pending {
            _ = await task.value
        }
    }

    private func startJanitorIfNeeded() {
        if janitorTask != nil {
            return
        }

        let dispatcher = self.dispatcher
        janitorTask = Task.detached(priority: .background) { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: Self.janitorIntervalNs)
                let evicted = dispatcher.reapExpired()
                for task in evicted {
                    _ = await task.value
                }
                if await self?.shouldStopJanitor() ?? true {
                    break
                }
            }
            await self?.clearJanitor()
        }
    }

    private func shouldStopJanitor() -> Bool {
        dispatcher.activeCount == 0
    }

    private func clearJanitor() {
        janitorTask = nil
    }
}

private final class AppDiscoveryFocusDispatcher: @unchecked Sendable {
    private struct Entry {
        let targetPid: pid_t
        let restoreTo: NSRunningApplication
        let deadline: UInt64
    }

    private let suppressionDelayNs: UInt64
    private let maxLifetimeNs: UInt64
    private let lock = NSLock()
    private var entries: [UUID: Entry] = [:]
    private var pendingRestoreTasks: [Task<Void, Never>] = []
    private var observer: NSObjectProtocol?

    init(suppressionDelayNs: UInt64, maxLifetimeNs: UInt64) {
        self.suppressionDelayNs = suppressionDelayNs
        self.maxLifetimeNs = maxLifetimeNs
    }

    var activeCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return entries.count
    }

    func add(targetPid: pid_t, restoreTo: NSRunningApplication) -> AppDiscoverySuppressionHandle {
        let handle = AppDiscoverySuppressionHandle()
        let deadline = monotonicNow() &+ maxLifetimeNs

        lock.lock()
        entries[handle.id] = Entry(
            targetPid: targetPid,
            restoreTo: restoreTo,
            deadline: deadline
        )
        let needsObserver = observer == nil
        lock.unlock()

        if needsObserver {
            installObserver()
        }

        return handle
    }

    func remove(handle: AppDiscoverySuppressionHandle) -> [Task<Void, Never>] {
        lock.lock()
        entries.removeValue(forKey: handle.id)
        let shouldRemoveObserver = entries.isEmpty
        let token = observer
        if shouldRemoveObserver {
            observer = nil
        }
        let pending = pendingRestoreTasks
        if shouldRemoveObserver {
            pendingRestoreTasks = []
        }
        lock.unlock()

        if shouldRemoveObserver, let token {
            NSWorkspace.shared.notificationCenter.removeObserver(token)
        }

        return pending
    }

    @discardableResult
    func reapExpired() -> [Task<Void, Never>] {
        let now = monotonicNow()

        lock.lock()
        for (id, entry) in entries where now > entry.deadline {
            entries.removeValue(forKey: id)
        }
        let shouldRemoveObserver = entries.isEmpty
        let token = observer
        if shouldRemoveObserver {
            observer = nil
        }
        let pending = shouldRemoveObserver ? pendingRestoreTasks : []
        if shouldRemoveObserver {
            pendingRestoreTasks = []
        }
        lock.unlock()

        if shouldRemoveObserver, let token {
            NSWorkspace.shared.notificationCenter.removeObserver(token)
        }

        return pending
    }

    private func installObserver() {
        let token = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification,
            object: nil,
            queue: nil
        ) { [weak self] note in
            self?.handleActivation(note: note)
        }

        lock.lock()
        if observer == nil {
            observer = token
            lock.unlock()
        } else {
            lock.unlock()
            NSWorkspace.shared.notificationCenter.removeObserver(token)
        }
    }

    private func handleActivation(note: Notification) {
        guard
            let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
        else {
            return
        }

        let activatedPid = app.processIdentifier
        reapExpired()

        lock.lock()
        let restoreCandidates = entries.values
            .filter {
                $0.targetPid == activatedPid
                    || ($0.targetPid == 0 && activatedPid != $0.restoreTo.processIdentifier)
            }
            .map(\.restoreTo)
        lock.unlock()

        guard let restoreTo = restoreCandidates.first else {
            return
        }

        let delayNs = suppressionDelayNs
        let task = Task.detached {
            try? await Task.sleep(nanoseconds: delayNs)
            await MainActor.run {
                _ = restoreTo.activate(options: [])
            }
        }

        lock.lock()
        pendingRestoreTasks.append(task)
        lock.unlock()
    }
}

private func monotonicNow() -> UInt64 {
    var time = timespec()
    clock_gettime(CLOCK_MONOTONIC_RAW, &time)
    return UInt64(time.tv_sec) &* 1_000_000_000 &+ UInt64(time.tv_nsec)
}

import ApplicationServices
import AppKit
import CoreGraphics
import Darwin
import Foundation

public enum PermissionSupport {
    public static let bundleDisplayName = "JTWingman"
    public static let bundleIdentifier = "com.jtwingman"
    public static let developmentBundleDisplayName = "JTWingman (Dev)"
    public static let developmentBundleIdentifier = "com.jtwingman.dev"

    private static let releaseAppBundleName = "\(bundleDisplayName).app"
    private static let developmentAppBundleName = "\(developmentBundleDisplayName).app"

    public static func currentPermissionStatusSource() -> PermissionStatusSource {
        permissionStatusSource(
            bundleURL: Bundle.main.bundleURL,
            bundleIdentifier: Bundle.main.bundleIdentifier,
            executableURL: Bundle.main.executableURL,
            processIdentifier: getpid(),
            parentProcessIdentifier: getppid()
        )
    }

    public static func currentBundleDisplayName(bundle: Bundle = .main) -> String {
        let displayName = bundle.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
        let bundleName = bundle.object(forInfoDictionaryKey: kCFBundleNameKey as String) as? String

        return displayName ?? bundleName ?? (isDevelopmentBundleIdentifier(bundle.bundleIdentifier) ? developmentBundleDisplayName : bundleDisplayName)
    }

    public static func isJTWingmanBundleIdentifier(_ bundleIdentifier: String?) -> Bool {
        bundleIdentifier == Self.bundleIdentifier || bundleIdentifier == developmentBundleIdentifier
    }

    public static func currentAppBundleURL() -> URL? {
        let runningBundleURL = resolvedMainAppBundleURL()
        return preferredPermissionAppBundleURL(
            preferredInstalledBundleURL: preferredInstalledAppBundleURL(),
            runningBundleURL: runningBundleURL,
            fallbackDevelopmentBundleURL: fallbackDevelopmentAppBundleURL(),
            preferRunningBundle: runningBundleURL != nil
        )
    }

    public static func currentPermissionClients() -> [PermissionClientRecord] {
        let runningBundleURL = resolvedMainAppBundleURL()
        let installedBundleURL = preferredInstalledAppBundleURL()
        let developmentBundleURL = fallbackDevelopmentAppBundleURL()
        let primaryBundleURL = preferredPermissionAppBundleURL(
            preferredInstalledBundleURL: installedBundleURL,
            runningBundleURL: runningBundleURL,
            fallbackDevelopmentBundleURL: developmentBundleURL,
            preferRunningBundle: runningBundleURL != nil
        )
        let mainBundleIdentifier = resolvedBundleIdentifier(for: runningBundleURL) ?? Bundle.main.bundleIdentifier
        return permissionClients(
            primaryBundleURL: primaryBundleURL,
            runningBundleURL: runningBundleURL,
            mainBundleIdentifier: mainBundleIdentifier,
            includeCanonicalBundleIdentifier: !isDevelopmentBundleIdentifier(mainBundleIdentifier)
        )
    }

    public static func openSystemSettings(for permission: SystemPermissionKind) {
        NSWorkspace.shared.open(permission.settingsURL)
    }

    @discardableResult
    public static func requestAccessibilityPrompt() -> Bool {
        let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
        return AXIsProcessTrustedWithOptions(options)
    }

    @discardableResult
    public static func requestScreenRecordingPrompt() -> Bool {
        CGRequestScreenCaptureAccess()
    }

    static func preferredPermissionAppBundleURL(
        preferredInstalledBundleURL: URL?,
        runningBundleURL: URL?,
        fallbackDevelopmentBundleURL: URL?,
        preferRunningBundle: Bool = false
    ) -> URL? {
        if preferRunningBundle {
            return runningBundleURL ?? preferredInstalledBundleURL ?? fallbackDevelopmentBundleURL
        }

        return preferredInstalledBundleURL ?? runningBundleURL ?? fallbackDevelopmentBundleURL
    }

    static func permissionClients(
        primaryBundleURL: URL?,
        runningBundleURL: URL?,
        mainBundleIdentifier: String?,
        includeCanonicalBundleIdentifier: Bool = true,
        canonicalBundleIdentifier: String = bundleIdentifier
    ) -> [PermissionClientRecord] {
        var records: [PermissionClientRecord] = []
        var seen = Set<PermissionClientRecord>()

        func append(_ record: PermissionClientRecord?) {
            guard let record, seen.insert(record).inserted else {
                return
            }
            records.append(record)
        }

        if includeCanonicalBundleIdentifier {
            append(PermissionClientRecord(identifier: canonicalBundleIdentifier, type: 0))
        }

        if let mainBundleIdentifier,
           (!includeCanonicalBundleIdentifier || mainBundleIdentifier != canonicalBundleIdentifier)
        {
            append(PermissionClientRecord(identifier: mainBundleIdentifier, type: 0))
        }

        if let primaryBundleURL {
            append(PermissionClientRecord(identifier: primaryBundleURL.standardizedFileURL.path, type: 1))
        }

        if let runningBundleURL {
            append(PermissionClientRecord(identifier: runningBundleURL.standardizedFileURL.path, type: 1))
        }

        return records
    }

    static func permissionStatusSource(
        bundleURL: URL,
        bundleIdentifier: String?,
        executableURL: URL?,
        processIdentifier: Int32,
        parentProcessIdentifier: Int32
    ) -> PermissionStatusSource {
        let standardizedBundleURL = bundleURL.standardizedFileURL
        let standardizedExecutableURL = executableURL?.standardizedFileURL
        let attribution: PermissionStatusAttribution
        let note: String
        let isOwnResponsibleProcess = parentProcessIdentifier == 1

        if standardizedBundleURL.pathExtension == "app",
           bundleIdentifier == Self.bundleIdentifier,
           isOwnResponsibleProcess,
           executableIsInsideAppBundle(
               executableURL: standardizedExecutableURL,
               bundleURL: standardizedBundleURL
           )
        {
            attribution = .runningApp
            note = "These booleans reflect the running JTWingman app bundle's TCC identity."
        } else if standardizedBundleURL.pathExtension == "app",
                  bundleIdentifier == developmentBundleIdentifier,
                  isOwnResponsibleProcess,
                  executableIsInsideAppBundle(
                      executableURL: standardizedExecutableURL,
                      bundleURL: standardizedBundleURL
                  )
        {
            attribution = .developmentBundle
            note = "These booleans reflect the running JTWingman development app bundle's TCC identity."
        } else {
            attribution = .cliProcess
            note = "These booleans reflect this process or the app that launched it, such as Terminal or an IDE, not JTWingman's own app-bundle TCC identity."
        }

        return PermissionStatusSource(
            attribution: attribution,
            processIdentifier: processIdentifier,
            parentProcessIdentifier: parentProcessIdentifier,
            executablePath: standardizedExecutableURL?.path,
            bundleIdentifier: bundleIdentifier,
            bundlePath: standardizedBundleURL.path,
            note: note
        )
    }

    private static func executableIsInsideAppBundle(
        executableURL: URL?,
        bundleURL: URL
    ) -> Bool {
        guard let executablePath = executableURL?.standardizedFileURL.path else {
            return false
        }

        let macOSDirectoryPath = bundleURL
            .appendingPathComponent("Contents/MacOS", isDirectory: true)
            .standardizedFileURL
            .path

        return executablePath.hasPrefix(macOSDirectoryPath + "/")
    }

    static func preferredInstalledAppBundleURL(candidates: [URL]) -> URL? {
        var seenPaths = Set<String>()

        for candidate in candidates {
            let standardizedURL = candidate.standardizedFileURL
            if seenPaths.insert(standardizedURL.path).inserted {
                return standardizedURL
            }
        }

        return nil
    }

    private static func preferredInstalledAppBundleURL() -> URL? {
        var candidates: [URL] = []
        var seenPaths = Set<String>()

        func appendCandidate(_ bundleURL: URL?) {
            guard let bundleURL else {
                return
            }

            let standardizedURL = bundleURL.standardizedFileURL
            guard seenPaths.insert(standardizedURL.path).inserted else {
                return
            }

            guard isValidAppBundle(standardizedURL) else {
                return
            }

            candidates.append(standardizedURL)
        }

        appendCandidate(NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleIdentifier))

        for directory in standardApplicationDirectories() {
            appendCandidate(directory.appendingPathComponent(releaseAppBundleName, isDirectory: true))
        }

        return preferredInstalledAppBundleURL(candidates: candidates)
    }

    private static func fallbackDevelopmentAppBundleURL() -> URL? {
        guard let executableURL = Bundle.main.executableURL?.standardizedFileURL else {
            return nil
        }

        var directoryURL = executableURL.deletingLastPathComponent()

        while directoryURL.path != "/" {
            for (bundleName, acceptedBundleIdentifiers) in [
                (developmentAppBundleName, Set([developmentBundleIdentifier])),
                (releaseAppBundleName, Set([bundleIdentifier])),
            ] {
                let candidate = directoryURL
                    .appendingPathComponent("dist", isDirectory: true)
                    .appendingPathComponent(bundleName, isDirectory: true)

                if isValidAppBundle(candidate, acceptedBundleIdentifiers: acceptedBundleIdentifiers) {
                    return candidate
                }
            }

            let parentURL = directoryURL.deletingLastPathComponent()
            if parentURL == directoryURL {
                break
            }
            directoryURL = parentURL
        }

        return nil
    }

    private static func standardApplicationDirectories() -> [URL] {
        let fileManager = FileManager.default
        let directories = fileManager.urls(for: .applicationDirectory, in: .allDomainsMask).map {
            $0.standardizedFileURL
        }

        return uniqueStandardizedURLs(directories)
    }

    private static func uniqueStandardizedURLs(_ urls: [URL]) -> [URL] {
        var uniqueURLs: [URL] = []
        var seenPaths = Set<String>()

        for url in urls {
            let standardizedURL = url.standardizedFileURL
            if seenPaths.insert(standardizedURL.path).inserted {
                uniqueURLs.append(standardizedURL)
            }
        }

        return uniqueURLs
    }

    private static func resolvedMainAppBundleURL() -> URL? {
        let bundleURL = Bundle.main.bundleURL.standardizedFileURL
        guard bundleURL.pathExtension == "app",
              isValidAppBundle(bundleURL, acceptedBundleIdentifiers: [bundleIdentifier, developmentBundleIdentifier])
        else {
            return nil
        }

        return bundleURL
    }

    private static func resolvedBundleIdentifier(for bundleURL: URL?) -> String? {
        guard let bundleURL, let bundle = Bundle(url: bundleURL) else {
            return nil
        }

        return bundle.bundleIdentifier
    }

    private static func isDevelopmentBundleIdentifier(_ bundleIdentifier: String?) -> Bool {
        bundleIdentifier == developmentBundleIdentifier
    }

    private static func isValidAppBundle(
        _ bundleURL: URL,
        acceptedBundleIdentifiers: Set<String> = [bundleIdentifier]
    ) -> Bool {
        let fileManager = FileManager.default
        let infoPlistURL = bundleURL.appendingPathComponent("Contents/Info.plist")
        guard fileManager.fileExists(atPath: infoPlistURL.path),
              let bundle = Bundle(url: bundleURL),
              let executableName = bundle.object(forInfoDictionaryKey: kCFBundleExecutableKey as String) as? String,
              !executableName.isEmpty,
              acceptedBundleIdentifiers.contains(bundle.bundleIdentifier ?? "")
        else {
            return false
        }

        let executableURL = bundleURL.appendingPathComponent("Contents/MacOS/\(executableName)")
        return fileManager.fileExists(atPath: executableURL.path)
    }
}

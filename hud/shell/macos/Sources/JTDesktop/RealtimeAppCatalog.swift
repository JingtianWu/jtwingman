import AppKit
import Foundation
import JTWingmanComputerUse

public protocol RealtimeInstalledApplicationLoading: Sendable {
    func loadInstalledApplications() async throws -> [AppCatalogEntry]
}

public protocol RealtimeApplicationResolving: Sendable {
    func resolveApplication(
        bundleIdentifier: String
    ) async -> RealtimeResolvedApplication?
}

public struct RealtimeResolvedApplication: Sendable, Equatable {
    public let entry: AppCatalogEntry
    public let applicationURL: URL

    public init(entry: AppCatalogEntry, applicationURL: URL) {
        self.entry = entry
        self.applicationURL = applicationURL
    }
}

public struct ComputerUseInstalledApplicationLoader:
    RealtimeInstalledApplicationLoading
{
    private let service: ComputerUseService

    public init(service: ComputerUseService = ComputerUseService()) {
        self.service = service
    }

    public func loadInstalledApplications() async throws -> [AppCatalogEntry] {
        await Task.detached { [service] in
            service.installedApplications().map {
                AppCatalogEntry(
                    name: $0.name,
                    bundleID: $0.bundleIdentifier
                )
            }
        }.value
    }
}

public struct NSWorkspaceApplicationResolver: RealtimeApplicationResolving {
    public init() {}

    public func resolveApplication(
        bundleIdentifier: String
    ) async -> RealtimeResolvedApplication? {
        guard !bundleIdentifier.isEmpty,
              let url = NSWorkspace.shared.urlForApplication(
                  withBundleIdentifier: bundleIdentifier
              )
        else {
            return nil
        }
        let bundle = Bundle(url: url)
        let canonicalBundleID = bundle?.bundleIdentifier
            ?? bundleIdentifier
        let name = bundle?.object(
            forInfoDictionaryKey: "CFBundleDisplayName"
        ) as? String
            ?? bundle?.object(
                forInfoDictionaryKey: "CFBundleName"
            ) as? String
            ?? url.deletingPathExtension().lastPathComponent
        return RealtimeResolvedApplication(
            entry: AppCatalogEntry(
                name: name,
                bundleID: canonicalBundleID
            ),
            applicationURL: url
        )
    }
}

public enum RealtimeAppCatalogAvailability: Sendable, Equatable {
    case available
    case unavailable
}

public struct RealtimeAppCatalogTurnSnapshot: Sendable, Equatable {
    public let catalog: AppCatalog?
    public let availability: RealtimeAppCatalogAvailability
    public let systemMessage: String?

    public init(
        catalog: AppCatalog?,
        availability: RealtimeAppCatalogAvailability,
        systemMessage: String?
    ) {
        self.catalog = catalog
        self.availability = availability
        self.systemMessage = systemMessage
    }
}

public enum RealtimeApplicationValidation: Sendable, Equatable {
    case resolved(RealtimeResolvedApplication)
    case notFound(bundleIdentifier: String)
    case catalogUnavailable
}

public actor RealtimeAppCatalogCache {
    private let loader: any RealtimeInstalledApplicationLoading
    private let resolver: any RealtimeApplicationResolving

    private var entries: [AppCatalogEntry] = []

    public init(
        loader: any RealtimeInstalledApplicationLoading =
            ComputerUseInstalledApplicationLoader(),
        resolver: any RealtimeApplicationResolving =
            NSWorkspaceApplicationResolver()
    ) {
        self.loader = loader
        self.resolver = resolver
    }

    public func refreshForTurn() async -> RealtimeAppCatalogTurnSnapshot {
        if let loaded = try? await loader.loadInstalledApplications() {
            let normalized = Self.normalized(loaded)
            if !normalized.isEmpty {
                entries = normalized
            }
        }
        return snapshot()
    }

    public func validate(
        bundleIdentifier: String,
        against snapshot: RealtimeAppCatalogTurnSnapshot
    ) async -> RealtimeApplicationValidation {
        guard snapshot.availability == .available,
              let catalog = snapshot.catalog,
              !catalog.apps.isEmpty
        else {
            return .catalogUnavailable
        }
        let requestedBundleID = bundleIdentifier.trimmingCharacters(
            in: .whitespacesAndNewlines
        )
        guard !requestedBundleID.isEmpty,
              let allowedEntry = catalog.apps.first(where: {
                  $0.bundleID.caseInsensitiveCompare(requestedBundleID)
                      == .orderedSame
              })
        else {
            return .notFound(bundleIdentifier: requestedBundleID)
        }

        if let resolved = await resolver.resolveApplication(
            bundleIdentifier: allowedEntry.bundleID
        ), resolved.entry.bundleID.caseInsensitiveCompare(requestedBundleID)
            == .orderedSame
        {
            return .resolved(resolved)
        }

        entries.removeAll {
            $0.bundleID.caseInsensitiveCompare(allowedEntry.bundleID)
                == .orderedSame
        }
        return .notFound(bundleIdentifier: requestedBundleID)
    }

    private func snapshot() -> RealtimeAppCatalogTurnSnapshot {
        guard !entries.isEmpty else {
            return RealtimeAppCatalogTurnSnapshot(
                catalog: nil,
                availability: .unavailable,
                systemMessage: nil
            )
        }
        return RealtimeAppCatalogTurnSnapshot(
            catalog: AppCatalog(apps: entries),
            availability: .available,
            systemMessage: Self.systemMessage(entries: entries)
        )
    }

    private static func normalized(
        _ entries: [AppCatalogEntry]
    ) -> [AppCatalogEntry] {
        var byBundleID: [String: AppCatalogEntry] = [:]
        for entry in entries {
            let name = entry.name.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            let bundleID = entry.bundleID.trimmingCharacters(
                in: .whitespacesAndNewlines
            )
            guard !name.isEmpty, !bundleID.isEmpty else { continue }
            let key = bundleID.lowercased()
            guard byBundleID[key] == nil else { continue }
            byBundleID[key] = AppCatalogEntry(name: name, bundleID: bundleID)
        }
        return byBundleID.values.sorted { lhs, rhs in
            let names = lhs.name.localizedCaseInsensitiveCompare(rhs.name)
            if names != .orderedSame { return names == .orderedAscending }
            return lhs.bundleID.localizedCaseInsensitiveCompare(rhs.bundleID)
                == .orderedAscending
        }
    }

    private static func systemMessage(entries: [AppCatalogEntry]) -> String {
        let catalog = AppCatalog(apps: entries)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let data = try? encoder.encode(catalog)
        let json = data.flatMap { String(data: $0, encoding: .utf8) }
            ?? #"{"apps":[]}"#
        return """
        # Application Catalog

        Installed applications available for semantic selection.

        \(json)
        """
    }
}

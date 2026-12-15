import Foundation

/// What the page's PDF view hands over goes into a folder, Downloads in the HUD, under a name no file
/// there has yet ("report.pdf", then "report 1.pdf", and so on). The file is written aside first and
/// then moved into place, with its progress published as a download's is.
enum HudDownloads {
    static func save(_ data: Data, suggestedFilename: String, in folder: URL) throws {
        let fileManager = FileManager.default
        let url = folder.appendingPathComponent(suggestedFilename)
        let tempURL = fileManager.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        // First save file in a temporary directory
        try data.write(to: tempURL)
        // Then move the file to the download location
        try withPublishedProgress(url: url) {
            try moveItem(at: tempURL, to: url, incrementingIndexIfExists: true)
        }
    }

    @discardableResult
    static func moveItem(at srcURL: URL, to destURL: URL, incrementingIndexIfExists flag: Bool) throws -> URL {
        guard srcURL != destURL else { return destURL }
        guard flag else {
            try FileManager.default.moveItem(at: srcURL, to: destURL)
            return destURL
        }
        return try withNonExistentUrl(for: destURL, incrementingIndexIfExistsUpTo: 10000) { url in
            try FileManager.default.moveItem(at: srcURL, to: url)
            return url
        }
    }

    static func withNonExistentUrl<T>(
        for desiredURL: URL,
        incrementingIndexIfExistsUpTo limit: UInt,
        pathExtension: String? = nil,
        continueOn shouldContinue: (Error) -> Bool = { ($0 as? CocoaError)?.code == .fileWriteFileExists },
        perform operation: (URL) throws -> T
    ) throws -> T {
        var suffix = pathExtension ?? desiredURL.pathExtension
        if !suffix.hasPrefix(".") {
            suffix = "." + suffix
        }
        if !desiredURL.pathExtension.isEmpty {
            if !desiredURL.path.hasSuffix(suffix) {
                suffix = "." + desiredURL.pathExtension
            }
        } else {
            suffix = ""
        }

        let ownerDirectory = desiredURL.deletingLastPathComponent()
        let lastPathComponent = desiredURL.lastPathComponent
        let fileNameWithoutExtension = lastPathComponent.hasSuffix(suffix)
            ? String(lastPathComponent.dropLast(suffix.count)) : lastPathComponent

        var index: UInt = 0
        repeat {
            let desiredURL: URL = {
                // Zero means we haven't tried anything yet, so use the suggested name.
                // Otherwise, simply append the file name with the copy number.
                guard index > 0 else { return desiredURL }
                return ownerDirectory.appendingPathComponent("\(fileNameWithoutExtension) \(index)\(suffix)")
            }()

            if !FileManager.default.fileExists(atPath: desiredURL.path) {
                do {
                    return try operation(desiredURL)
                } catch {
                    guard shouldContinue(error) else { throw error }
                    // This is expected, as moveItem throws an error if the file already exists
                    index += 1
                }
            }
            index += 1
        } while index <= limit
        // If it gets beyond the limit then chances are something else is wrong
        log("Failed to move file to \(desiredURL.deletingLastPathComponent().path), attempt: \(index)")
        throw CocoaError(.fileWriteFileExists)
    }

    /// Publishes the file's progress while `block` puts it in place, as a download's is.
    static func withPublishedProgress(url: URL, block: () throws -> Void) throws {
        let progress = Progress(totalUnitCount: 1)
        progress.fileOperationKind = .downloading
        progress.kind = .file
        progress.isPausable = false
        progress.isCancellable = false
        progress.fileURL = url

        defer { progress.unpublish() }
        progress.publish()

        try block()
        progress.completedUnitCount = progress.totalUnitCount
    }
}

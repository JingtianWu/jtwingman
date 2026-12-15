import AppKit
import PDFKit
import UniformTypeIdentifiers
import WebKit

/// What the page asks of a stored attachment.
enum HudAttachmentAction: String {
    case open
    case reveal
    case copy
    /// Whether a PDF can be drawn: the web view's PDF view reads it with PDFKit, and shows a blank
    /// page when that fails.
    case checkPDF = "check-pdf"
}

/// The files the user attached, as the backend keeps them under the data folder. The page shows
/// them through a scheme of their own and asks to open, reveal or copy them. Nothing outside the
/// attachments folder is served, opened or copied; a file the chat names elsewhere, such as one a
/// tool read, can only be shown in Finder.
@MainActor
final class HudAttachmentFiles: NSObject, WKURLSchemeHandler, WKScriptMessageHandlerWithReply {
    static let scheme = "jt-attachment"

    private let root: URL
    private let page: URL
    /// Runs an action that brings another app forward once the HUD is out of the way.
    var leaveHud: (@escaping @MainActor () -> Void) -> Void = { $0() }
    /// Where Copy puts a file; tests give their own.
    var pasteboard = NSPasteboard.general
    weak var webView: WKWebView?

    init(root: URL, page: URL) {
        self.root = root
        self.page = page
    }

    /// The stored file a path names, links resolved, only inside the attachments folder.
    func storedFile(_ path: String) -> URL? {
        guard path.hasPrefix("/") else { return nil }
        let file = URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL
        let root = root.resolvingSymlinksInPath().standardizedFileURL
        let rootPath = root.path.hasSuffix("/") ? root.path : root.path + "/"
        var isDirectory: ObjCBool = false
        guard file.path.hasPrefix(rootPath),
              FileManager.default.fileExists(atPath: file.path, isDirectory: &isDirectory),
              !isDirectory.boolValue
        else { return nil }
        return file
    }

    /// The file an action may act on: a stored attachment for any action, and any existing file or
    /// folder for Reveal, which neither opens nor runs it.
    func target(of action: HudAttachmentAction, path: String) -> URL? {
        if let file = storedFile(path) { return file }
        guard action == .reveal, path.hasPrefix("/") else { return nil }
        let file = URL(fileURLWithPath: path).standardizedFileURL
        return FileManager.default.fileExists(atPath: file.path) ? file : nil
    }

    // MARK: - Serving

    func webView(_: WKWebView, start task: WKURLSchemeTask) {
        guard let url = task.request.url else {
            task.didFailWithError(URLError(.badURL))
            return
        }
        let reply = Self.response(
            for: url, range: task.request.value(forHTTPHeaderField: "Range"),
            origin: Self.origin(of: page), file: url.scheme == Self.scheme ? storedFile(url.path) : nil)
        task.didReceive(reply.response)
        if !reply.body.isEmpty {
            task.didReceive(reply.body)
        }
        task.didFinish()
    }

    func webView(_: WKWebView, stop _: WKURLSchemeTask) {}

    struct Reply {
        let response: HTTPURLResponse
        let body: Data
    }

    /// A stored file, or the part a `Range` header asks for, as HTTP the page may read.
    static func response(for url: URL, range: String?, origin: String, file: URL?) -> Reply {
        // The page reads a file's size from the part it asked for.
        var headers = [
            "Access-Control-Allow-Origin": origin, "Access-Control-Expose-Headers": "Content-Range",
            "Accept-Ranges": "bytes",
        ]
        func reply(_ status: Int, _ body: Data = Data()) -> Reply {
            headers["Content-Length"] = String(body.count)
            let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
            return Reply(response: response, body: body)
        }
        guard let file, let handle = try? FileHandle(forReadingFrom: file),
              let size = try? handle.seekToEnd()
        else { return reply(404) }
        defer { try? handle.close() }
        headers["Content-Type"] = mimeType(for: file)
        guard let range else {
            try? handle.seek(toOffset: 0)
            return reply(200, (try? handle.readToEnd()) ?? Data())
        }
        guard let bytes = byteRange(range, size: size) else {
            headers["Content-Range"] = "bytes */\(size)"
            return reply(416)
        }
        try? handle.seek(toOffset: bytes.lowerBound)
        let body = (try? handle.read(upToCount: Int(bytes.upperBound - bytes.lowerBound + 1))) ?? Data()
        headers["Content-Range"] = "bytes \(bytes.lowerBound)-\(bytes.upperBound)/\(size)"
        return reply(206, body)
    }

    /// The bytes of a single-range `Range` header, `bytes=a-b`, `bytes=a-` or `bytes=-n`, within
    /// a file of `size` bytes; nil when it asks for none of them.
    static func byteRange(_ header: String, size: UInt64) -> ClosedRange<UInt64>? {
        guard size > 0, header.hasPrefix("bytes="), !header.contains(",") else { return nil }
        let parts = header.dropFirst("bytes=".count).split(separator: "-", omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        let first = UInt64(parts[0].trimmingCharacters(in: .whitespaces))
        let last = UInt64(parts[1].trimmingCharacters(in: .whitespaces))
        switch (first, last) {
        case let (start?, end?) where start <= end && start < size:
            return start...min(end, size - 1)
        case let (start?, nil) where parts[1].isEmpty && start < size:
            return start...(size - 1)
        case let (nil, suffix?) where parts[0].isEmpty && suffix > 0:
            return (size - min(suffix, size))...(size - 1)
        default:
            return nil
        }
    }

    static func mimeType(for file: URL) -> String {
        UTType(filenameExtension: file.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
    }

    static func origin(of page: URL) -> String {
        guard let scheme = page.scheme, let host = page.host else { return "null" }
        return page.port.map { "\(scheme)://\(host):\($0)" } ?? "\(scheme)://\(host)"
    }

    // MARK: - Actions

    /// The page waits for the answer: `{ok: true}`, or `{ok: false, error}` when the action could not be done.
    func userContentController(
        _: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor (Any?, String?) -> Void
    ) {
        guard message.name == "attachment",
              message.webView === webView,
              message.frameInfo.isMainFrame,
              HudExternalLinks.isTrustedSource(message.frameInfo.request.url, page: page),
              let body = message.body as? [String: Any],
              let action = (body["type"] as? String).flatMap(HudAttachmentAction.init(rawValue:)),
              let path = body["path"] as? String
        else {
            replyHandler(["ok": false, "error": "Invalid attachment request"], nil)
            return
        }
        guard let file = target(of: action, path: path) else {
            log("attachment action ignored: not a stored attachment")
            replyHandler(["ok": false, "error": "Not a stored attachment"], nil)
            return
        }
        if action == .checkPDF {
            replyHandler(["ok": true, "readable": perform(action, on: file)], nil)
            return
        }
        replyHandler(perform(action, on: file) ? ["ok": true] : ["ok": false, "error": "Could not copy the file"], nil)
    }

    /// Whether the action was done, or for the PDF check whether the PDF can be drawn. Opening and
    /// revealing are handed on, so of the actions only Copy can fail here.
    @discardableResult
    func perform(_ action: HudAttachmentAction, on file: URL) -> Bool {
        switch action {
        case .open:
            leaveHud { NSWorkspace.shared.open(file) }
            return true
        case .reveal:
            leaveHud { NSWorkspace.shared.activateFileViewerSelecting([file]) }
            return true
        case .copy:
            // As Finder's Copy: the file itself, which pastes into Finder, Mail and the like.
            pasteboard.clearContents()
            return pasteboard.writeObjects([file as NSURL])
        case .checkPDF:
            return PDFDocument(url: file) != nil
        }
    }
}

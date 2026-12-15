import Foundation
import OSLog
import WebKit

private let pageLogger = Logger(subsystem: "com.jtwingman.jt", category: "Page")

/// The built page inside JT.app, served through a scheme of its own: the web view does not run a
/// page's module script loaded straight from disk. Nothing outside the page's folder is served.
final class HudPageFiles: NSObject, WKURLSchemeHandler {
    static let scheme = "jt-hud"
    static let host = "app"
    static let page = URL(string: "\(scheme)://\(host)/")!

    private let root: URL

    init(root: URL) {
        self.root = root
    }

    func webView(_: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
        guard let url = urlSchemeTask.request.url else {
            urlSchemeTask.didFailWithError(NSError(domain: "Page", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "missing url",
            ]))
            return
        }

        let response = self.response(for: url)
        let mime = response.mime
        let data = response.data
        let encoding = Self.textEncodingName(forMimeType: mime)

        let urlResponse = URLResponse(
            url: url,
            mimeType: mime,
            expectedContentLength: data.count,
            textEncodingName: encoding)
        urlSchemeTask.didReceive(urlResponse)
        urlSchemeTask.didReceive(data)
        urlSchemeTask.didFinish()
    }

    func webView(_: WKWebView, stop _: WKURLSchemeTask) {
        // no-op
    }

    struct PageResponse {
        let mime: String
        let data: Data
    }

    func response(for url: URL) -> PageResponse {
        guard url.scheme == Self.scheme else {
            return self.html("Invalid scheme.")
        }
        guard url.host == Self.host else {
            return self.html("Unknown host.")
        }

        // Path mapping: request path maps directly into the page's folder.
        var path = url.path
        if let qIdx = path.firstIndex(of: "?") { path = String(path[..<qIdx]) }
        if path.hasPrefix("/") { path.removeFirst() }
        path = path.removingPercentEncoding ?? path

        let resolved = self.resolveFileURL(root: self.root, requestPath: path)
        guard let fileURL = resolved else {
            return self.html("Not Found", title: "JT: 404")
        }

        // Resolve symlinks before enforcing the root boundary so links inside the page's folder
        // cannot escape to arbitrary host files.
        let resolvedRoot = self.root.resolvingSymlinksInPath().standardizedFileURL
        let resolvedFile = fileURL.resolvingSymlinksInPath().standardizedFileURL
        guard self.isFileURL(resolvedFile, withinDirectory: resolvedRoot) else {
            return self.html("Forbidden", title: "JT: 403")
        }

        do {
            let data = try Data(contentsOf: resolvedFile)
            let mime = Self.mimeType(forExtension: resolvedFile.pathExtension)
            let servedPath = resolvedFile.path
            pageLogger.debug("served \(path, privacy: .public) -> \(servedPath, privacy: .public)")
            return PageResponse(mime: mime, data: data)
        } catch {
            let failedPath = resolvedFile.path
            let errorText = error.localizedDescription
            pageLogger
                .error(
                    "failed reading \(failedPath, privacy: .public): \(errorText, privacy: .public)")
            return self.html("Failed to read file.", title: "JT error")
        }
    }

    private func resolveFileURL(root: URL, requestPath: String) -> URL? {
        let fm = FileManager()
        var candidate = root.appendingPathComponent(requestPath, isDirectory: false)

        var isDir: ObjCBool = false
        if fm.fileExists(atPath: candidate.path, isDirectory: &isDir) {
            if isDir.boolValue {
                if let idx = self.resolveIndex(in: candidate) { return idx }
                return nil
            }
            return candidate
        }

        // Directory index behavior:
        // - "/yolo" serves "<yolo>/index.html" if that directory exists.
        if !requestPath.isEmpty, !requestPath.hasSuffix("/") {
            candidate = root.appendingPathComponent(requestPath, isDirectory: true)
            if fm.fileExists(atPath: candidate.path, isDirectory: &isDir), isDir.boolValue {
                if let idx = self.resolveIndex(in: candidate) { return idx }
            }
        }

        // Root fallback:
        // - "/" serves "<root>/index.html" if present.
        if requestPath.isEmpty {
            return self.resolveIndex(in: root)
        }

        return nil
    }

    private func resolveIndex(in dir: URL) -> URL? {
        let fm = FileManager()
        let a = dir.appendingPathComponent("index.html", isDirectory: false)
        if fm.fileExists(atPath: a.path) { return a }
        let b = dir.appendingPathComponent("index.htm", isDirectory: false)
        if fm.fileExists(atPath: b.path) { return b }
        return nil
    }

    private func isFileURL(_ fileURL: URL, withinDirectory rootURL: URL) -> Bool {
        let rootPath = rootURL.path.hasSuffix("/") ? rootURL.path : rootURL.path + "/"
        return fileURL.path == rootURL.path || fileURL.path.hasPrefix(rootPath)
    }

    private func html(_ body: String, title: String = "JT") -> PageResponse {
        let html = """
        <!doctype html>
        <html>
          <head>
            <meta charset="utf-8" />
            <meta name="viewport" content="width=device-width, initial-scale=1" />
            <title>\(title)</title>
            <style>
              :root { color-scheme: dark; }
              html,body { height:100%; margin:0; }
              body {
                font: 13px -apple-system, system-ui;
                display:flex;
                align-items:center;
                justify-content:center;
                background: #1e1e1e;
                color:#e6e6e6;
              }
              .card {
                max-width: 520px;
                padding: 18px 18px;
                border-radius: 12px;
                border: 1px solid rgba(255,255,255,.16);
                box-shadow: 0 10px 30px rgba(0,0,0,.08);
              }
              .muted { color:#9a9a9a; margin-top:8px; }
              code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
            </style>
          </head>
          <body>
            <div class="card">
              <div>\(body)</div>
            </div>
          </body>
        </html>
        """
        return PageResponse(mime: "text/html", data: Data(html.utf8))
    }

    static func textEncodingName(forMimeType mimeType: String) -> String? {
        if mimeType.hasPrefix("text/") { return "utf-8" }
        switch mimeType {
        case "application/javascript", "application/json", "image/svg+xml":
            return "utf-8"
        default:
            return nil
        }
    }

    static func mimeType(forExtension ext: String) -> String {
        switch ext.lowercased() {
        // Note: WKURLSchemeHandler uses URLResponse(mimeType:), which expects a bare MIME type
        // (no `; charset=...`). Encoding is provided via URLResponse(textEncodingName:).
        case "html", "htm": "text/html"
        case "js", "mjs": "application/javascript"
        case "css": "text/css"
        case "json", "map": "application/json"
        case "svg": "image/svg+xml"
        case "png": "image/png"
        case "jpg", "jpeg": "image/jpeg"
        case "gif": "image/gif"
        case "ico": "image/x-icon"
        case "woff2": "font/woff2"
        case "woff": "font/woff"
        case "ttf": "font/ttf"
        case "wasm": "application/wasm"
        default: "application/octet-stream"
        }
    }
}

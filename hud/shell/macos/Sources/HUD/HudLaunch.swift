import Foundation

/// Where the shell finds the backend and the page. JT.app carries both: the backend package
/// under `Resources/codex` and the built page under `Resources/web`. Development runs the shell
/// outside an app and names them in the environment, which also overrides the app's own. A
/// backend named in the environment is a development run: the shell may start it, and never
/// relies on the agent.
struct HudLaunch: Equatable {
    enum Problem: Error, Equatable {
        case noBackend
        case invalidPage(String)
    }

    static let developmentPage = URL(string: "http://127.0.0.1:5173/")!

    let backend: URL
    let backendMode: BackendMode
    let page: URL
    /// The built page's folder, when the page is the one the app carries.
    let pageRoot: URL?

    /// `app` is the app's `Resources` folder, or nil outside an app.
    static func resolve(environment: [String: String], app: URL?) -> Result<HudLaunch, Problem> {
        func named(_ key: String) -> String? {
            environment[key].flatMap { $0.isEmpty ? nil : $0 }
        }
        let developmentBackend = named("JT_BACKEND").map(URL.init(fileURLWithPath:))
        guard let backend = developmentBackend ?? app?.appendingPathComponent("codex/bin/codex-app-server")
        else { return .failure(.noBackend) }
        let mode: BackendMode = developmentBackend == nil ? .agent : .development
        if let raw = named("JT_PAGE") {
            guard let page = URL(string: raw) else { return .failure(.invalidPage(raw)) }
            return .success(HudLaunch(backend: backend, backendMode: mode, page: page, pageRoot: nil))
        }
        if let app {
            return .success(HudLaunch(
                backend: backend, backendMode: mode, page: HudPageFiles.page,
                pageRoot: app.appendingPathComponent("web", isDirectory: true)))
        }
        return .success(HudLaunch(backend: backend, backendMode: mode, page: developmentPage, pageRoot: nil))
    }

    /// The running app's `Resources` folder, or nil when the shell runs outside an app.
    static func appResources(_ bundle: Bundle = .main) -> URL? {
        bundle.bundleURL.pathExtension == "app" ? bundle.resourceURL : nil
    }
}

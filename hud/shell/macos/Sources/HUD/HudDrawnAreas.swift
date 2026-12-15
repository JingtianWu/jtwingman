import WebKit

/// Where the page draws something, from points a step apart, so nothing here depends on how the
/// page is laid out. Each area reaches half a step around its points.
@MainActor
enum HudDrawnAreas {
    nonisolated static let step: CGFloat = 24

    /// The areas in the page's coordinates, one for each run of drawn points in a row, and whether
    /// a dialog is open. Under one the page gives no points for anything but the dialog.
    static func ask(_ page: WKWebView, answer: @escaping @MainActor (_ areas: [CGRect], _ dialogOpen: Bool) -> Void) {
        page.evaluateJavaScript(script) { result, _ in
            let result = result as? [String: Any]
            let areas = (result?["runs"] as? [[Double]] ?? []).map { run in
                CGRect(x: run[0], y: run[1], width: run[2] - run[0], height: 0).insetBy(dx: -step / 2, dy: -step / 2)
            }
            answer(areas, result?["dialogOpen"] as? Bool == true)
        }
    }

    // A dialog's backdrop fills the window, but only the dialog itself counts.
    private static let script = """
        (() => {
          const step = \(step), runs = [];
          for (let y = step / 2; y < innerHeight; y += step) {
            let run = null;
            for (let x = step / 2; x < innerWidth; x += step) {
              const element = document.elementFromPoint(x, y);
              const box = element && element !== document.body && element !== document.documentElement
                ? element.getBoundingClientRect() : null;
              if (box && x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) {
                if (run) run[2] = x; else runs.push(run = [x, y, x]);
              } else {
                run = null;
              }
            }
          }
          return { runs, dialogOpen: document.querySelector("dialog:modal") !== null };
        })()
        """
}

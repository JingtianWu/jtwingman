
### `browser_action`

- **When to use**: When one of the following supported browser actions is needed:
  - `open_url`: Opens a specific web destination.
  - `open_web_search`: Submits a web search in a browser. This is not a retrieval action.
  - `open_tab`: Opens a new browser tab.
  - `open_window`: Opens a new browser window.
  - `open_private_window`: Opens a new private browser window.
  - `close_tab`: Closes the current tab.
  - `back`: Goes back in the current tab.
  - `forward`: Goes forward in the current tab.
  - `reload`: Reloads the current tab.
- Use `open_in` only when the task instruction explicitly requests a new tab, new window, or private window.
- When opening a URL or submitting a search in a requested new browser surface, set `open_in` on that same call; do not create the surface with a separate action first.
- **When not to use**: Do not use `close_tab`, `back`, `forward`, or `reload` when doing so would interrupt an ongoing page operation or discard in-progress work, unless that effect is required by the task instruction.

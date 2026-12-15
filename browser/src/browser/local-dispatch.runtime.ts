import {
  createBrowserControlContext,
  startBrowserControlServiceFromConfig,
} from "../control-service.js";
/**
 * Local browser control dispatch bridge.
 *
 * Starts the browser control service when needed and dispatches requests
 * through the in-process route dispatcher for local Browser tool calls.
 */
import {
  createBrowserRouteDispatcher,
  type BrowserDispatchRequest,
  type BrowserDispatchResponse,
} from "./routes/dispatcher.js";

/** Dispatch one browser-control request through the local in-process router. */
export async function dispatchBrowserControlRequest(
  req: BrowserDispatchRequest,
): Promise<BrowserDispatchResponse> {
  const started = await startBrowserControlServiceFromConfig();
  if (!started) {
    return {
      status: 503,
      body: { error: "browser control disabled: browser.enabled=false. Set browser.enabled=true." },
    };
  }
  const dispatcher = createBrowserRouteDispatcher(createBrowserControlContext());
  await req.assertCurrent?.();
  return await dispatcher.dispatch(req);
}

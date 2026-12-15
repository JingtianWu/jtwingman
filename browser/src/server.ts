import express from "express";
import { createSubsystemLogger } from "#host/logging-core";
import {
  createBrowserControlContext,
  ensureBrowserControlRuntime,
  getBrowserControlState,
  stopBrowserControlRuntime,
  withBrowserControlStart,
} from "./browser-control-state.js";
import { loadBrowserConfigForRuntimeRefresh } from "./browser/config-refresh-source.js";
import { resolveBrowserConfig } from "./browser/config.js";
import { resolveBrowserControlAuth } from "./browser/control-auth.js";
import { listenBrowserHttpServer } from "./browser/http-listen.js";
import { registerBrowserRoutes } from "./browser/routes/index.js";
import type { BrowserServerState } from "./browser/server-context.js";
import {
  installBrowserAuthMiddleware,
  installBrowserCommonMiddleware,
} from "./browser/server-middleware.js";
import { registerConversationCleanupRoute } from "./conversation-cleanup.js";
import { registerBrowserMcpRoute } from "./mcp-server.js";

const log = createSubsystemLogger("browser");
const logServer = log.child("server");

async function startBrowserControlServerUnlocked(): Promise<BrowserServerState | null> {
  const current = getBrowserControlState();
  if (current?.server) {
    return current;
  }

  const browserCfg = loadBrowserConfigForRuntimeRefresh();
  const resolved = resolveBrowserConfig(browserCfg.browser);
  if (!resolved.enabled) {
    return null;
  }

  const browserAuth = resolveBrowserControlAuth();
  if (!browserAuth.token) {
    logServer.error("browser control startup aborted: JT_BROWSER_TOKEN is not set.");
    return null;
  }

  const app = express();
  installBrowserCommonMiddleware(app);
  installBrowserAuthMiddleware(app, browserAuth);

  const ctx = createBrowserControlContext();
  registerBrowserRoutes(app, ctx);
  registerBrowserMcpRoute(app);
  registerConversationCleanupRoute(app);

  const port = resolved.controlPort;
  const server = await listenBrowserHttpServer(app, port, "127.0.0.1").catch((err: unknown) => {
    logServer.error(`JT browser server failed to bind 127.0.0.1:${port}: ${String(err)}`);
    return null;
  });

  if (!server) {
    return null;
  }

  let state: BrowserServerState;
  try {
    state = await ensureBrowserControlRuntime({
      server,
      port,
      resolved,
      owner: "server",
      onWarn: (message) => logServer.warn(message),
    });
  } catch (err) {
    await new Promise<void>((resolve) => {
      server.close(() => resolve());
    });
    throw err;
  }
  logServer.info(`Browser control listening on http://127.0.0.1:${port}/ (auth=token)`);
  return state;
}

export async function startBrowserControlServerFromConfig(): Promise<BrowserServerState | null> {
  return await withBrowserControlStart(startBrowserControlServerUnlocked);
}

/** Stops the Browser control HTTP server. */
export async function stopBrowserControlServer(): Promise<void> {
  await stopBrowserControlRuntime({
    requestedBy: "server",
    closeServer: true,
    onWarn: (message) => logServer.warn(message),
  });
}

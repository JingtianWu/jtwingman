// JT's browser service. JT's backend starts it with `JT_BROWSER_HOME` (its home in the data
// folder) and `JT_BROWSER_TOKEN`, reads the ready line from stdout, and stops it with SIGTERM
// or by closing stdin.
import { getRuntimeConfig } from "#host/runtime-config-snapshot";
import { closeKeyedStateDatabase, openKeyedStore } from "#host/keyed-store";
import { createSubsystemLogger } from "#host/logging-core";
import { installUnhandledRejectionHandler } from "#host/process-lifecycle";
import { getBrowserControlState } from "./browser-control-state.js";
import { getOptionalBrowserStateRuntime } from "./browser-runtime-state.js";
import {
  drainBrowserSessionTabStore,
  initializeBrowserSessionTabStore,
} from "./browser/session-tab-store.js";
import { configureSystemProfileImportStateStore } from "./browser/system-profile-import-state.js";
import { noteChromeMcpBrowserReadiness } from "./doctor-browser.js";
import { startBrowserControlServerFromConfig, stopBrowserControlServer } from "./server.js";

const log = createSubsystemLogger("browser");

async function main() {
  installUnhandledRejectionHandler();
  initializeBrowserSessionTabStore({ state: { openKeyedStore } });
  configureSystemProfileImportStateStore(
    openKeyedStore({ namespace: "browser.system-profile-import", maxEntries: 1 }),
  );
  await noteChromeMcpBrowserReadiness(getRuntimeConfig());

  const state = await startBrowserControlServerFromConfig();
  if (!state) {
    log.error("browser service did not start");
    process.exit(1);
  }

  let stopping = false;
  const stop = async () => {
    if (stopping) {
      return;
    }
    stopping = true;
    try {
      await stopBrowserControlServer();
      const runtime = getOptionalBrowserStateRuntime();
      if (runtime) {
        await drainBrowserSessionTabStore(runtime);
      }
    } finally {
      closeKeyedStateDatabase();
      process.exit(0);
    }
  };
  process.once("SIGTERM", () => void stop());
  process.once("SIGINT", () => void stop());
  process.stdin.once("end", () => void stop());
  process.stdin.once("close", () => void stop());
  process.stdin.resume();

  process.stdout.write(
    `${JSON.stringify({ ready: true, port: getBrowserControlState()?.port })}\n`,
  );
}

void main();

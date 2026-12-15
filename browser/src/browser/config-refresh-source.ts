import type { ServiceConfig } from "#host/config-contracts";
import { getRuntimeConfig, getRuntimeConfigSourceSnapshot } from "#host/runtime-config-snapshot";

export function loadBrowserConfigForRuntimeRefresh(): ServiceConfig {
  return getRuntimeConfigSourceSnapshot() ?? getRuntimeConfig();
}

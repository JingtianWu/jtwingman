/**
 * Runtime dependency barrel for the Browser agent tool.
 *
 * Kept separate from browser-tool.ts so tests can mock the tool boundary while
 * production still imports SDK helpers and browser client actions lazily.
 */
import { getRuntimeConfig } from "#host/runtime-config-snapshot";

export { getRuntimeConfig };
export type { AnyAgentTool } from "#host/agent-harness-runtime";
export {
  imageResultFromFile,
  jsonResult,
  readPositiveIntegerParam,
  readStringParam,
} from "#host/channel-actions";
export { wrapExternalContent } from "#host/security-runtime";
export { normalizeOptionalString, readStringValue } from "#host/string-coerce-runtime";
export type { BrowserToolCapabilities } from "./browser-tool.schema.js";
export {
  browserAct,
  browserArmDialog,
  browserArmFileChooser,
  browserConsoleMessages,
  browserRequests,
  browserErrors,
  browserPageText,
  browserEmulateSetting,
  browserDownload,
  browserNavigate,
  browserPdfSave,
  browserScreenshotAction,
  browserWaitForDownload,
} from "./browser/client-actions.js";
export {
  browserCloseTab,
  browserDoctor,
  browserFocusTab,
  browserImportProfile,
  browserOpenTab,
  browserProfiles,
  browserSystemProfiles,
  browserSnapshot,
  browserStart,
  browserStatus,
  browserStop,
  browserTabs,
} from "./browser/client.js";
export type { BrowserTabsResult } from "./browser/client.js";
export { resolveBrowserConfig, resolveProfile } from "./browser/config.js";
export { DEFAULT_AI_SNAPSHOT_MAX_CHARS } from "./browser/constants.js";
export { resolveExistingUploadPaths } from "./browser/paths.js";
export { getBrowserProfileCapabilities } from "./browser/profile-capabilities.js";
export {
  touchSessionBrowserTab,
  trackSessionBrowserTab,
  untrackSessionBrowserTab,
} from "./browser/session-tab-registry.js";

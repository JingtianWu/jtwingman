import type { BrowserEngineAdapter } from "./types.js";

export const chromiumEngine: BrowserEngineAdapter = {
  descriptor: {
    id: "chromium",
    label: "Chromium",
    launchMode: "managed-or-attach",
    sessionScope: "browser",
    screenshotFidelity: "rendered",
  },
  requiresDedicatedEndpoint: false,
  canReconnectForSafeReads: true,
  supportsRequest: () => true,
  capabilities(profile) {
    const usesChromeMcp = profile.driver === "existing-session";
    const isRemote = !usesChromeMcp && !profile.cdpIsLoopback;
    const localManaged = !usesChromeMcp && !isRemote;
    return {
      supportsBatchActions: profile.driver !== "existing-session",
      supportsDownloads: profile.driver !== "existing-session",
      supportsPdf: profile.driver !== "existing-session",
      supportsRequests: profile.driver !== "existing-session",
      supportsErrors: profile.driver !== "existing-session",
      supportsPageText: profile.driver !== "existing-session",
      supportsEmulation: profile.driver !== "existing-session",
      supportsScreenshots: true,
      supportsVisualActions: true,
      supportsUploads: true,
      supportsDialogs: true,
      supportsStorage: true,
      supportsConsole: true,
      supportsMultipleTabs: true,
      supportsNativeSnapshots: true,
      mode: usesChromeMcp ? "local-existing-session" : isRemote ? "remote-cdp" : "local-managed",
      isRemote,
      // A loopback attach-only endpoint can terminate in Docker or a tunnel.
      // Only a JT-owned browser is known to share this filesystem.
      browserFilesystemLocal: localManaged && !profile.attachOnly,
      usesChromeMcp,
      usesPersistentPlaywright: isRemote,
      supportsPerTabWs: localManaged,
      supportsJsonTabEndpoints: localManaged,
      supportsReset: localManaged,
      supportsManagedTabLimit: localManaged,
    };
  },
};

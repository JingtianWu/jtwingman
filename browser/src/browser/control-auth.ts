import { normalizeOptionalString } from "#host/string-coerce-runtime";

/** Auth material accepted by browser-control HTTP middleware. */
export type BrowserControlAuth = {
  token?: string;
};

/**
 * JT's backend generates a token for each start of the browser service and passes it in
 * `JT_BROWSER_TOKEN`; it is the backend's only credential for the service.
 */
export function resolveBrowserControlAuth(
  env: NodeJS.ProcessEnv = process.env,
): BrowserControlAuth {
  const token = normalizeOptionalString(env.JT_BROWSER_TOKEN);
  return token ? { token } : {};
}

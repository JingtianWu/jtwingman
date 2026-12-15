/**
 * Browser-specific default ports and derived CDP ranges.
 */
type PortRange = { start: number; end: number };

const DEFAULT_BROWSER_CDP_PORT_RANGE_START = 19800;
const DEFAULT_BROWSER_CDP_PORT_RANGE_END = 19899;
const DEFAULT_BROWSER_CDP_PORT_RANGE_SPAN =
  DEFAULT_BROWSER_CDP_PORT_RANGE_END - DEFAULT_BROWSER_CDP_PORT_RANGE_START;

/** Default loopback port for the Browser control server. */
export const DEFAULT_BROWSER_CONTROL_PORT = 19791;

/** Environment variable that moves the control port (and the CDP range derived from it). */
export const BROWSER_CONTROL_PORT_ENV_KEY = "JT_BROWSER_CONTROL_PORT";

/** The control port: `JT_BROWSER_CONTROL_PORT` when it is a valid port, else the default. */
export function resolveBrowserControlPort(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env[BROWSER_CONTROL_PORT_ENV_KEY]?.trim();
  const port = raw && /^\d+$/.test(raw) ? Number(raw) : Number.NaN;
  return Number.isInteger(port) && port > 0 && port <= 65535 ? port : DEFAULT_BROWSER_CONTROL_PORT;
}

function derivePort(base: number, offset: number, fallback: number): number {
  const port = base + offset;
  return Number.isFinite(port) && port > 0 && port <= 65535 ? port : fallback;
}

/** Derives the managed Chrome CDP port range from the Browser control port. */
export function deriveDefaultBrowserCdpPortRange(browserControlPort: number): PortRange {
  const start = derivePort(browserControlPort, 9, DEFAULT_BROWSER_CDP_PORT_RANGE_START);
  const end = start + DEFAULT_BROWSER_CDP_PORT_RANGE_SPAN;
  if (end <= 65535) {
    return { start, end };
  }
  return {
    start: DEFAULT_BROWSER_CDP_PORT_RANGE_START,
    end: DEFAULT_BROWSER_CDP_PORT_RANGE_END,
  };
}

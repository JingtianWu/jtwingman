// Resolves the browser service's home without initializing process-wide state.
import path from "node:path";

/** The browser service's home, `<data folder>/browser`, which JT's backend passes in `JT_BROWSER_HOME`. */
export function resolveConfigDir(env: NodeJS.ProcessEnv = process.env): string {
  const home = env.JT_BROWSER_HOME?.trim();
  if (!home) {
    throw new Error("JT_BROWSER_HOME is not set: JT's backend starts the browser service with it.");
  }
  return path.resolve(home);
}

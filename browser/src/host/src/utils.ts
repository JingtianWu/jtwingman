// Shared filesystem and path helpers.
import { resolveConfigDir } from "./infra/config-dir.js";
import { resolveUserPath } from "./infra/home-dir.js";
export { resolveConfigDir, resolveUserPath };
// The service's home, fixed for the process by JT_BROWSER_HOME.
export const CONFIG_DIR = resolveConfigDir();

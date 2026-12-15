/** Merge child environments; later sources override earlier ones and undefined unsets. */
export function mergeProcessEnv(
  sources: ReadonlyArray<NodeJS.ProcessEnv | undefined>,
): Record<string, string> {
  const merged: Record<string, string> = {};
  for (const source of sources) {
    if (!source) {
      continue;
    }
    for (const key of Object.keys(source)) {
      const value = source[key];
      if (value === undefined) {
        delete merged[key];
      } else {
        merged[key] = value;
      }
    }
  }

  return merged;
}

// Native diagnostics need executable/account/temp routing, not the application's environment.
const DIAGNOSTIC_PROCESS_ENV_KEYS = new Set([
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "TMPDIR",
  "TMP",
  "TEMP",
  "LANG",
  "LANGUAGE",
  "TZ",
  "LC_ALL",
  "LC_COLLATE",
  "LC_CTYPE",
  "LC_MESSAGES",
  "LC_MONETARY",
  "LC_NUMERIC",
  "LC_TIME",
  "LC_ADDRESS",
  "LC_IDENTIFICATION",
  "LC_MEASUREMENT",
  "LC_NAME",
  "LC_PAPER",
  "LC_TELEPHONE",
]);

/** Project only native port/process diagnostic context; never mutate the parent environment. */
export function resolveDiagnosticProcessEnv(
  env: NodeJS.ProcessEnv = process.env,
): Record<string, string> {
  return Object.fromEntries(
    Object.entries(mergeProcessEnv([env])).filter(([key]) => DIAGNOSTIC_PROCESS_ENV_KEYS.has(key)),
  );
}

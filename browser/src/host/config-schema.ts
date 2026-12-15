// The browser service's settings file: the `browser` block, with JT's managed driver, and `logging`.
import { z } from "zod";

/** Operator-configurable SSRF policy for browser navigation and CDP endpoints. */
export const SsrFPolicyConfigSchema = z
  .object({
    dangerouslyAllowPrivateNetwork: z.boolean().optional(),
    allowRfc2544BenchmarkRange: z.boolean().optional(),
    allowIpv6UniqueLocalRange: z.boolean().optional(),
    allowedHostnames: z.array(z.string()).optional(),
    blockedHostnames: z.array(z.string()).optional(),
  })
  .strict();

const BrowserSnapshotDefaultsSchema = z
  .object({
    /** Default snapshot mode (applies when mode is not provided). */
    mode: z.literal("efficient").optional(),
  })
  .strict()
  .optional();

export const BrowserConfigSchema = z
  .strictObject({
    enabled: z.boolean().optional(),
    /** Allow importing cookies from the user's real Chrome-family profile into a managed profile (macOS). Default: true. */
    allowSystemProfileImport: z.boolean().optional(),
    /** If false, disable browser act:evaluate (arbitrary JS). Default: true */
    evaluateEnabled: z.boolean().optional(),
    /** Base URL of the CDP endpoint (for remote browsers). Default: loopback CDP on the derived port. */
    cdpUrl: z.string().optional(),
    /** Override the browser executable path (all platforms). */
    executablePath: z.string().optional(),
    /** Start Chrome headless (best-effort). Default: false */
    headless: z.boolean().optional(),
    /** Pass --no-sandbox to Chrome. Default: false */
    noSandbox: z.boolean().optional(),
    /** If true: never launch; only attach to an existing browser. Default: false */
    attachOnly: z.boolean().optional(),
    /** Default profile to use when profile param is omitted. Default: "jt" */
    defaultProfile: z.string().optional(),
    /** Default snapshot options (applied by the browser tool when unset). */
    snapshotDefaults: BrowserSnapshotDefaultsSchema,
    /** SSRF policy for browser navigation/open-tab operations. */
    ssrfPolicy: SsrFPolicyConfigSchema.optional(),
    profiles: z
      .record(
        z.string().regex(/^[a-z0-9-]+$/, "Profile names must be alphanumeric with hyphens only"),
        z
          .strictObject({
            /** Browser engine capability preset. Lightpanda is an external, semantic-only CDP service. */
            engine: z.enum(["chromium", "lightpanda"]).optional(),
            /** CDP port for this profile. Allocated once at creation, persisted permanently. */
            cdpPort: z.number().int().min(1).max(65535).optional(),
            /** CDP/DevTools endpoint URL for this profile (remote CDP or existing-session endpoint attach). */
            cdpUrl: z.string().optional(),
            /** Explicit user data directory for existing-session Chrome MCP attachment. */
            userDataDir: z.string().optional(),
            /** Override the Chrome MCP command for existing-session profiles. */
            mcpCommand: z.string().optional(),
            /** Extra Chrome MCP arguments for existing-session profiles. */
            mcpArgs: z.array(z.string()).optional(),
            /** Profile driver (default: jt, JT's own managed browser). */
            driver: z.union([z.literal("jt"), z.literal("existing-session")]).optional(),
            /** If true, launch this profile in headless mode. Falls back to browser.headless. */
            headless: z.boolean().optional(),
            /** Browser executable path for this profile. Falls back to browser.executablePath. */
            executablePath: z.string().optional(),
            /** If true, never launch a browser for this profile; only attach. Falls back to browser.attachOnly. */
            attachOnly: z.boolean().optional(),
          })
          .refine((value) => value.driver === "existing-session" || value.cdpPort || value.cdpUrl, {
            message: "Profile must set cdpPort or cdpUrl",
          })
          .refine((value) => value.driver === "existing-session" || !value.userDataDir, {
            message: 'Profile userDataDir is only supported with driver="existing-session"',
          })
          .superRefine((value, ctx) => {
            if (value.engine !== "lightpanda") {
              return;
            }
            const endpoint = value.cdpUrl ? URL.parse(value.cdpUrl) : null;
            if (!endpoint || !["ws:", "wss:"].includes(endpoint.protocol)) {
              ctx.addIssue({
                code: "custom",
                path: ["cdpUrl"],
                message: "Lightpanda requires an explicit ws:// or wss:// CDP endpoint",
              });
            }
            if (value.attachOnly !== true) {
              ctx.addIssue({
                code: "custom",
                path: ["attachOnly"],
                message: "Lightpanda requires attachOnly: true; JT does not launch it",
              });
            }
            if (value.driver !== undefined && value.driver !== "jt") {
              ctx.addIssue({
                code: "custom",
                path: ["driver"],
                message: 'Lightpanda requires the default "jt" CDP driver',
              });
            }
            for (const key of [
              "cdpPort",
              "userDataDir",
              "mcpCommand",
              "mcpArgs",
              "headless",
              "executablePath",
            ] as const) {
              if (value[key] !== undefined) {
                ctx.addIssue({
                  code: "custom",
                  path: [key],
                  message: `Lightpanda does not support the profile ${key} setting`,
                });
              }
            }
          }),
      )
      .optional(),
    /**
     * Additional Chrome launch arguments.
     * Useful for stealth flags, window size overrides, or custom user-agent strings.
     * Example: ["--window-size=1920,1080", "--disable-infobars"]
     */
    extraArgs: z.array(z.string()).optional(),
    /** Best-effort cleanup policy for tabs opened by conversations. */
    tabCleanup: z
      .strictObject({
        /** Enable best-effort cleanup for tracked conversation browser tabs. Default: true */
        enabled: z.boolean().optional(),
      })
      .optional(),
  })
  .superRefine((value, ctx) => {
    const endpoints = new Map<string, { name: string; engine?: string }>();
    for (const [name, profile] of Object.entries(value.profiles ?? {})) {
      const endpoint = profile.cdpUrl ? URL.parse(profile.cdpUrl) : null;
      if (!endpoint) {
        continue;
      }
      const key = endpoint.toString().replace(/\/$/, "");
      const previous = endpoints.get(key);
      if (previous && (previous.engine === "lightpanda" || profile.engine === "lightpanda")) {
        ctx.addIssue({
          code: "custom",
          path: ["profiles", name, "cdpUrl"],
          message: `Lightpanda requires a dedicated CDP endpoint; also used by profile "${previous.name}"`,
        });
      }
      endpoints.set(key, { name, engine: profile.engine });
    }
  });

/** Log redaction: extra patterns merged with the built-in ones. */
export const LoggingConfigSchema = z.strictObject({
  redactPatterns: z.array(z.string()).optional(),
});

export const ServiceConfigSchema = z.strictObject({
  browser: BrowserConfigSchema.optional(),
  logging: LoggingConfigSchema.optional(),
});

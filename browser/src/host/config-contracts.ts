// The browser service's settings types.
import type { z } from "zod";
import type {
  BrowserConfigSchema,
  LoggingConfigSchema,
  SsrFPolicyConfigSchema,
} from "./config-schema.js";

type BrowserSchemaInput = z.input<typeof BrowserConfigSchema>;

export type BrowserProfileConfig = NonNullable<BrowserSchemaInput["profiles"]>[string];

export type BrowserSnapshotDefaults = NonNullable<BrowserSchemaInput["snapshotDefaults"]>;

export type BrowserTabCleanupConfig = NonNullable<BrowserSchemaInput["tabCleanup"]>;

export type BrowserSsrFPolicyConfig = z.input<typeof SsrFPolicyConfigSchema>;

export type BrowserConfig = Omit<BrowserSchemaInput, "profiles" | "ssrfPolicy"> & {
  /** Named browser profiles with explicit CDP ports or URLs. */
  profiles?: Record<string, BrowserProfileConfig>;
  /** SSRF policy for browser navigation/open-tab operations. */
  ssrfPolicy?: BrowserSsrFPolicyConfig;
};

/** The service's whole settings file. */
export type ServiceConfig = {
  browser?: BrowserConfig;
  logging?: z.input<typeof LoggingConfigSchema>;
};

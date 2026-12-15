import { expectDefined } from "#host/packages/normalization-core/src/expect";
import { Value } from "typebox/value";
import { describe, expect, it } from "vitest";
import { createBrowserToolSchema, resolveBrowserToolCapabilities } from "./browser-tool.schema.js";
import { ACT_MAX_VIEWPORT_DIMENSION } from "./browser/act-policy.js";
import { resolveBrowserConfig, resolveProfile } from "./browser/config.js";
import { getBrowserProfileCapabilities } from "./browser/profile-capabilities.js";

describe("browser tool schema", () => {
  const BrowserToolSchema = createBrowserToolSchema(resolveBrowserToolCapabilities());
  it("advertises the viewport resize maximum on nested and flattened act params", () => {
    for (const scope of ["properties", "properties.request.properties"]) {
      for (const dimension of ["width", "height"]) {
        expect(BrowserToolSchema).toHaveProperty(
          `${scope}.${dimension}.maximum`,
          ACT_MAX_VIEWPORT_DIMENSION,
        );
      }
    }
  });
  it("hides Playwright-only actions for an existing-session binding", () => {
    const capabilities = resolveBrowserToolCapabilities({
      profileCapabilities: {
        supportsBatchActions: false,
        supportsDownloads: false,
        supportsPdf: false,
        supportsRequests: false,
        supportsErrors: false,
        supportsPageText: false,
        supportsEmulation: false,
      },
    });
    for (const action of [
      "requests",
      "errors",
      "text",
      "emulate",
      "pdf",
      "download",
      "waitfordownload",
    ]) {
      expect(capabilities.actions).not.toContain(action);
    }
    expect(capabilities.actions).toContain("snapshot");
    expect(capabilities.actions).toContain("console");
    const schema = createBrowserToolSchema(capabilities);
    for (const scope of ["properties", "properties.request.properties"]) {
      expect(schema).toHaveProperty(`${scope}.kind.enum`, expect.not.arrayContaining(["batch"]));
      expect(schema).toHaveProperty(
        `${scope}.kind.description`,
        expect.not.stringContaining("batch"),
      );
      expect(schema).toHaveProperty(`${scope}.actions`);
      expect(schema).toHaveProperty(`${scope}.stopOnError`);
      expect(schema).not.toHaveProperty(`${scope}.actions.description`);
      expect(schema).not.toHaveProperty(`${scope}.stopOnError.description`);
    }
  });

  it("advertises only semantic actions for a bound Lightpanda profile", () => {
    const profile = expectDefined(
      resolveProfile(
        resolveBrowserConfig({
          profiles: {
            lightweight: {
              engine: "lightpanda",
              cdpUrl: "ws://127.0.0.1:9222/",
              attachOnly: true,
            },
          },
        }),
        "lightweight",
      ),
      "Lightpanda profile",
    );
    const capabilities = resolveBrowserToolCapabilities({
      profileCapabilities: getBrowserProfileCapabilities(profile),
    });
    const schema = createBrowserToolSchema(capabilities);
    expect(Value.Check(schema, { action: "screenshot" })).toBe(false);
    expect(Value.Check(schema, { action: "text" })).toBe(true);
    expect(Value.Check(schema, { action: "act", request: { kind: "batch" } })).toBe(false);
    expect(Value.Check(schema, { action: "act", kind: "clickCoords" })).toBe(false);
    expect(schema.properties).not.toHaveProperty("selector");
    expect(Value.Check(schema, { action: "snapshot", snapshotFormat: "aria" })).toBe(false);
    expect(Value.Check(schema, { action: "snapshot", refs: "role" })).toBe(false);
    expect(Value.Check(schema, { action: "snapshot", snapshotFormat: "ai", refs: "aria" })).toBe(
      true,
    );
  });
});

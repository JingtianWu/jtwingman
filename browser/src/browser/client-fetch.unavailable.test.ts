import type { ServiceConfig } from "#host/config-contracts";
import "../test-support/browser-security.mock.js";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  loadConfig: vi.fn<() => ServiceConfig>(() => ({})),
  sourceConfig: null as ServiceConfig | null,
  startBrowserControlServiceFromConfig: vi.fn<() => Promise<null>>(async () => null),
  dispatch: vi.fn(),
}));

vi.mock("#host/runtime-config-snapshot", () => ({
  getRuntimeConfig: mocks.loadConfig,
  getRuntimeConfigSourceSnapshot: () => mocks.sourceConfig,
}));
vi.mock("../control-service.js", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../control-service.js")>()),
  createBrowserControlContext: vi.fn(() => ({})),
  startBrowserControlServiceFromConfig: mocks.startBrowserControlServiceFromConfig,
}));
vi.mock("./routes/dispatcher.js", () => ({
  createBrowserRouteDispatcher: () => ({ dispatch: mocks.dispatch }),
}));

const { fetchBrowserJson } = await import("./client-fetch.js");

async function expectThrownBrowserFetchError(
  request: () => Promise<unknown>,
  expected: { contains: string[]; omits: string[] },
) {
  const result = await request().catch((error: unknown) => error);
  expect(result).toBeInstanceOf(Error);
  if (!(result instanceof Error)) {
    throw new Error("Expected browser control refusal");
  }
  for (const text of expected.contains) {
    expect(result.message).toContain(text);
  }
  for (const text of expected.omits) {
    expect(result.message).not.toContain(text);
  }
}

describe("browser control availability diagnostics", () => {
  beforeEach(() => {
    mocks.loadConfig.mockReset().mockReturnValue({});
    mocks.sourceConfig = null;
    mocks.startBrowserControlServiceFromConfig.mockReset().mockResolvedValue(null);
    mocks.dispatch.mockReset();
  });

  it.each([
    {
      name: "browser config disablement",
      config: { browser: { enabled: false } },
      contains: ["browser.enabled=false", "browser.enabled=true"],
    },
  ])("explains $name at the local dispatch boundary", async ({ config, contains }) => {
    mocks.loadConfig.mockReturnValue(config);

    await expectThrownBrowserFetchError(() => fetchBrowserJson("/tabs"), {
      contains,
      omits: ["Restart", "not installed", "not yet loaded"],
    });
    expect(mocks.dispatch).not.toHaveBeenCalled();
  });
});

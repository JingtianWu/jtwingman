// Browser tests cover the control server's credential: the token JT's backend passes.
import { describe, expect, it } from "vitest";
import { resolveBrowserControlAuth } from "./control-auth.js";

describe("resolveBrowserControlAuth", () => {
  it("uses the token JT's backend passes in JT_BROWSER_TOKEN", () => {
    expect(resolveBrowserControlAuth({ JT_BROWSER_TOKEN: "backend-token" })).toEqual({
      token: "backend-token",
    });
  });

  it("trims the token", () => {
    expect(resolveBrowserControlAuth({ JT_BROWSER_TOKEN: "  backend-token \n" })).toEqual({
      token: "backend-token",
    });
  });

  it("has no credential when the token is missing or blank", () => {
    expect(resolveBrowserControlAuth({})).toEqual({});
    expect(resolveBrowserControlAuth({ JT_BROWSER_TOKEN: "   " })).toEqual({});
  });
});

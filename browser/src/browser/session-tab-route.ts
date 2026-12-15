import { asNullableRecord } from "#host/string-coerce-runtime";
import type { CloseTrackedCdpTargetResult } from "./cdp.helpers.js";
export type BrowserSessionTabRoute = { kind: "browser-control"; baseUrl?: string };

export function browserSessionTabRouteKey(route: BrowserSessionTabRoute): string {
  return `control:${route.baseUrl ?? ""}`;
}

export function parseBrowserSessionTabCloseResult(value: unknown): CloseTrackedCdpTargetResult {
  const status = asNullableRecord(value)?.status;
  if (
    status === "cancelled" ||
    status === "closed" ||
    status === "missing" ||
    status === "ownership-mismatch"
  ) {
    return { status };
  }
  return { status: "unavailable", reason: "target-close-failed" };
}

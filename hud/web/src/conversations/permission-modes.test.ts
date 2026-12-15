import { expect, it } from "vitest";
import { configuredPermissions, MODE_DESCRIPTIONS, modeOf } from "./permission-modes";

it("names reported modes without calling reviewed full access unrestricted", () => {
  expect(modeOf({ approvalPolicy: "on-request", approvalsReviewer: "user", sandbox: "dangerFullAccess" }))
    .toBe("guarded");
  expect(modeOf({ approvalPolicy: "on-request", approvalsReviewer: "auto_review", sandbox: "workspaceWrite" }))
    .toBe("workspace");
  expect(modeOf({ approvalPolicy: "never", approvalsReviewer: "user", sandbox: "dangerFullAccess" }))
    .toBe("full");
});

it("starts in the Guarded the backend saves for a new data folder", () => {
  expect(configuredPermissions({ approval_policy: "on-request", approvals_reviewer: "user", sandbox_mode: null,
    default_permissions: ":workspace" })).toEqual({
    mode: "guarded", settings: { approvalPolicy: "on-request", approvalsReviewer: "user", permissions: ":workspace" },
  });
});

it("says plainly that Full Access does not ask", () => {
  expect(MODE_DESCRIPTIONS.full).toContain("doesn't ask");
});

it("uses Full Access only when no permission policy is configured", () => {
  expect(configuredPermissions({ approval_policy: null, approvals_reviewer: null, sandbox_mode: null })).toEqual({
    mode: "full", settings: { approvalPolicy: "never", approvalsReviewer: "user", permissions: ":danger-full-access" },
  });
  expect(configuredPermissions({ approval_policy: "on-request", approvals_reviewer: "auto_review", sandbox_mode: "workspace-write" }))
    .toEqual({ mode: "workspace", settings: { approvalPolicy: "on-request", approvalsReviewer: "auto_review", permissions: ":workspace" } });
});

it("preserves configured profiles and approval policies instead of replacing them with presets", () => {
  expect(configuredPermissions({ approval_policy: "never", approvals_reviewer: null, sandbox_mode: null,
    default_permissions: ":read-only" })).toEqual({
    mode: undefined, settings: { approvalPolicy: "never", approvalsReviewer: "user", permissions: ":read-only" },
  });
  expect(configuredPermissions({ approval_policy: "on-request", approvals_reviewer: "auto_review", sandbox_mode: null,
    default_permissions: "project" })).toEqual({
    mode: undefined, settings: { approvalPolicy: "on-request", approvalsReviewer: "auto_review", permissions: "project" },
  });
});

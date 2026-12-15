// A conversation's execution permissions: each mode is a set of the backend's thread settings, and
// the settings a conversation reports name its mode.
import type { ApprovalsReviewer } from "../protocol/v2/ApprovalsReviewer";
import type { AskForApproval } from "../protocol/v2/AskForApproval";
import type { SandboxMode } from "../protocol/v2/SandboxMode";
import type { SandboxPolicy } from "../protocol/v2/SandboxPolicy";

export type PermissionMode = "read-only" | "guarded" | "workspace" | "full";

export const PERMISSION_MODES: readonly PermissionMode[] = ["read-only", "guarded", "workspace", "full"];

/// The mode a conversation starts in when the settings name none. The backend saves Guarded in a
/// new data folder's settings, so only one that had conversations before has none, and keeps the
/// Full Access it started with.
export const DEFAULT_PERMISSION_MODE: PermissionMode = "full";

export const PERMISSIONS_LABEL = "Execution permissions";
export const PERMISSIONS_HELP = "Choose what JT may do in this conversation.";

export const MODE_LABELS: Record<PermissionMode, string> = {
  "read-only": "Read Only",
  guarded: "Guarded",
  workspace: "Workspace",
  full: "Full Access",
};

/// What each mode asks. JT works in the home folder, so that is what its sandbox lets it write.
/// Claude Code and Gemini CLI ask before every change in their asking mode; in Workspace the AI
/// reviewer (JT's, or Codex's and Claude Code's own) hands the user only what it can't settle. A
/// background task in an app confirms sending and coming to the front in every mode.
export const MODE_DESCRIPTIONS: Record<PermissionMode, string> = {
  "read-only": "JT can look, not change. It asks you before a command changes a file or goes online.",
  guarded: "JT can change files anywhere in your home folder. It asks you before a command goes beyond that or online. Claude Code and Gemini CLI ask before each change.",
  workspace: "JT can change files anywhere in your home folder. Beyond that, an AI normally decides for JT, Codex and Claude Code, and you're asked only when it can't.",
  full: "JT doesn't ask before it changes any file, runs a command or goes online. Tasks in your apps still ask before sending something or coming to the front.",
};

export function defaultLabel(mode: PermissionMode | undefined): string {
  return mode ? `Default (${MODE_LABELS[mode]})` : "Default";
}

/// The thread settings a mode stands for.
export type ModeSettings = {
  approvalPolicy: AskForApproval;
  approvalsReviewer: ApprovalsReviewer;
  permissions: string;
};

export function modeSettings(mode: PermissionMode): ModeSettings {
  switch (mode) {
    case "read-only":
      return { permissions: ":read-only", approvalPolicy: "on-request", approvalsReviewer: "user" };
    case "guarded":
      return { permissions: ":workspace", approvalPolicy: "on-request", approvalsReviewer: "user" };
    case "workspace":
      return { permissions: ":workspace", approvalPolicy: "on-request", approvalsReviewer: "auto_review" };
    case "full":
      return { permissions: ":danger-full-access", approvalPolicy: "never", approvalsReviewer: "user" };
  }
}

type SandboxKind = SandboxMode | SandboxPolicy["type"];

/// The mode a conversation's reported settings are in.
export function modeOf(settings: {
  approvalPolicy: AskForApproval;
  approvalsReviewer: ApprovalsReviewer;
  sandbox: SandboxKind;
}): PermissionMode {
  const sandbox = settings.sandbox;
  if (sandbox === "read-only" || sandbox === "readOnly") return "read-only";
  const fullAccess = (sandbox === "danger-full-access" || sandbox === "dangerFullAccess") &&
    settings.approvalPolicy === "never";
  if (fullAccess) return "full";
  const reviewed = (sandbox === "workspace-write" || sandbox === "workspaceWrite") &&
    settings.approvalPolicy === "on-request" && settings.approvalsReviewer !== "user";
  return reviewed ? "workspace" : "guarded";
}

/// Reads the configured policy without replacing a named profile or approval policy with
/// the nearest preset. A custom profile keeps the plain Default label.
export function configuredPermissions(config: {
  approval_policy: AskForApproval | null;
  approvals_reviewer: ApprovalsReviewer | null;
  sandbox_mode: SandboxMode | null;
  default_permissions?: unknown;
}): { settings: ModeSettings; mode: PermissionMode | undefined } {
  const profile = typeof config.default_permissions === "string" ? config.default_permissions : null;
  if (config.approval_policy === null && config.approvals_reviewer === null &&
      config.sandbox_mode === null && profile === null) {
    return { settings: modeSettings(DEFAULT_PERMISSION_MODE), mode: DEFAULT_PERMISSION_MODE };
  }
  const sandbox = config.sandbox_mode ?? "read-only";
  const settings: ModeSettings = {
    approvalPolicy: config.approval_policy ?? "on-request",
    approvalsReviewer: config.approvals_reviewer ?? "user",
    permissions: profile ?? (sandbox === "workspace-write" ? ":workspace" : `:${sandbox}`),
  };
  const configuredSandbox = {
    ":read-only": "read-only",
    ":workspace": "workspace-write",
    ":danger-full-access": "danger-full-access",
  }[settings.permissions] as SandboxMode | undefined;
  const mode = configuredSandbox ? modeOf({ ...settings, sandbox: configuredSandbox }) : undefined;
  const preset = mode ? modeSettings(mode) : undefined;
  return {
    settings,
    mode: preset?.approvalPolicy === settings.approvalPolicy &&
      preset?.approvalsReviewer === settings.approvalsReviewer &&
      preset?.permissions === settings.permissions ? mode : undefined,
  };
}

import { expect, it, vi } from "vitest";
import type { Client } from "../client";
import type { ModelProviderSummary } from "../protocol/v2/ModelProviderSummary";
import { ModelSettings } from "./settings";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function provider(id: string, overrides: Partial<ModelProviderSummary> = {}): ModelProviderSummary {
  return {
    id,
    name: id.toUpperCase(),
    connectMethods: [{ id: "api-key", kind: "apiKey", label: "API key", hint: null, featured: true, fields: [] }],
    credentials: [],
    usesCommand: false,
    voice: null,
    ...overrides,
  };
}

const PROVIDERS = [
  provider("openai"),
  provider("anthropic", {
    credentials: [{ profileId: "anthropic:default", kind: "apiKey", label: null, endpoint: null, state: "ready", unusableUntil: null }],
  }),
  provider("openrouter", {
    connectMethods: [
      { id: "browser", kind: "signIn", label: "Sign in in the browser", hint: "Your account", featured: false, fields: [] },
      { id: "device", kind: "deviceCode", label: "Device code", hint: null, featured: false, fields: [] },
    ],
  }),
];

function model(id: string, extra: Record<string, unknown> = {}) {
  return { id, displayName: id, hidden: false, isDefault: false, ...extra };
}

function setup(reply: (method: string, params: Record<string, unknown>) => unknown = () => undefined) {
  const calls: Array<[string, Record<string, unknown>]> = [];
  const request = vi.fn(async (method: string, params: Record<string, unknown>) => {
    calls.push([method, params]);
    const answer = reply(method, params);
    if (answer instanceof Error) throw answer;
    if (answer !== undefined) return answer;
    switch (method) {
      case "config/read":
        return { config: { model_provider: null, model: "gpt-6-sol" } };
      case "modelProvider/list":
        return { data: PROVIDERS };
      case "model/list":
        return params.provider === "anthropic"
          ? { data: [model("claude-opus-5"), model("claude-sonnet-5", { isDefault: true })] }
          : { data: [model("gpt-6-sol"), model("hidden", { hidden: true })] };
      default:
        return {};
    }
  });
  const apply = vi.fn(async () => {});
  const applyVoice = vi.fn(async () => {});
  const openExternal = vi.fn();
  const settings = new ModelSettings({ request } as unknown as Client, () => {}, apply, openExternal, applyVoice);
  const methods = () => calls.map(([method]) => method);
  return { settings, calls, methods, apply, applyVoice, openExternal };
}

const OPENAI_VOICE = {
  models: ["gpt-realtime-2.1", "gpt-realtime-2.1-mini"],
  defaultModel: "gpt-realtime-2.1-mini",
  voicesByModel: { "gpt-realtime-2.1": ["marin", "cedar"], "gpt-realtime-2.1-mini": ["marin", "cedar"] },
};
const QWEN_VOICE = {
  models: ["qwen3.8-omni-flash-realtime", "qwen-omni-turbo-realtime"],
  defaultModel: "qwen3.8-omni-flash-realtime",
  voicesByModel: {
    "qwen3.8-omni-flash-realtime": ["Tina", "Cindy"],
    "qwen-omni-turbo-realtime": ["Chelsie", "Cherry"],
  },
};
const VOICE_PROVIDERS = [
  provider("openai", { voice: OPENAI_VOICE }),
  provider("anthropic"),
  provider("qwen", {
    voice: QWEN_VOICE,
    credentials: [{ profileId: "qwen:default", kind: "apiKey", label: null, endpoint: null, state: "ready", unusableUntil: null }],
  }),
];

it("loads the choice in the settings, and lists the provider's visible models", async () => {
  const { settings } = setup();
  await settings.load();
  expect([settings.reasoning.provider, settings.reasoning.model]).toEqual(["openai", "gpt-6-sol"]);
  expect(settings.reasoning.models.map((entry) => entry.id)).toEqual(["gpt-6-sol"]);
  expect(settings.reasoning.unsaved).toBe(false);
  // Connected providers come first in the choice; the common ways to connect lead.
  expect(settings.choosableProviders.map((entry) => entry.id)).toEqual(["anthropic", "openai", "openrouter"]);
  expect(settings.connected.map((entry) => entry.id)).toEqual(["anthropic"]);
  expect(settings.methods.featured.map(({ provider }) => provider.id)).toEqual(["openai", "anthropic"]);
  expect(settings.methods.others.map(({ method }) => method.id)).toEqual(["browser", "device"]);
});

it("a saved model the provider no longer lists falls back to its default, to be saved", async () => {
  const { settings, apply } = setup((method) =>
    method === "model/list" ? { data: [model("gpt-6-luna"), model("gpt-6.1-sol", { isDefault: true })] } : undefined);
  await settings.load();
  expect([settings.reasoning.savedModel, settings.reasoning.model]).toEqual(["gpt-6-sol", "gpt-6.1-sol"]);
  expect(settings.reasoning.unsaved).toBe(true);
  await settings.reasoning.save();
  expect(apply).toHaveBeenCalledWith({ provider: "openai", model: "gpt-6.1-sol", providerChanged: false });
});

it("saves another provider's default model and reopens the conversation on it", async () => {
  const { settings, calls, apply } = setup();
  await settings.load();
  await settings.reasoning.chooseProvider("anthropic");
  expect(settings.reasoning.model).toBe("claude-sonnet-5");
  await settings.reasoning.save();
  expect(calls.find(([method]) => method === "config/batchWrite")?.[1]).toEqual({
    edits: [
      { keyPath: "model_provider", value: "anthropic", mergeStrategy: "replace" },
      { keyPath: "model", value: "claude-sonnet-5", mergeStrategy: "replace" },
    ],
    reloadUserConfig: true,
  });
  expect(apply).toHaveBeenCalledWith({ provider: "anthropic", model: "claude-sonnet-5", providerChanged: true });
  expect(settings.reasoning.unsaved).toBe(false);
});

it("keeps the provider when only the model changes", async () => {
  const { settings, apply } = setup((method) =>
    method === "model/list" ? { data: [model("gpt-6-sol"), model("gpt-6-luna")] } : undefined);
  await settings.load();
  settings.reasoning.chooseModel("gpt-6-luna");
  await settings.reasoning.save();
  expect(apply).toHaveBeenCalledWith({ provider: "openai", model: "gpt-6-luna", providerChanged: false });
});

it("stores a key and lists the providers again", async () => {
  const { settings, calls, methods } = setup((method) => (method === "account/login/start" ? { type: "apiKey" } : undefined));
  await settings.load();
  settings.startConnect(settings.methods.featured[0]);
  await settings.submitConnect({ secret: " sk-test ", fields: { region: " ", endpoint: "https://e" } });
  expect(calls.find(([method]) => method === "account/login/start")?.[1]).toEqual({
    type: "apiKey", provider: "openai", apiKey: "sk-test", connectMethod: "api-key", fields: { endpoint: "https://e" },
  });
  expect(settings.connecting).toBeNull();
  expect(methods().filter((method) => method === "modelProvider/list")).toHaveLength(2);
});

it("keeps the form with the backend's words when a key is refused", async () => {
  const { settings } = setup((method) => (method === "account/login/start" ? new Error("the API key is empty") : undefined));
  await settings.load();
  settings.startConnect(settings.methods.featured[0]);
  await settings.submitConnect({ secret: "" });
  expect(settings.connecting).toMatchObject({ phase: "form", error: "the API key is empty" });
});

it("opens a browser sign-in and finishes when the backend says so", async () => {
  const { settings, openExternal, methods } = setup((method) =>
    method === "account/login/start" ? { type: "signIn", loginId: "l1", authUrl: "https://auth.x.ai/start" } : undefined);
  await settings.load();
  settings.startConnect(settings.methods.others[0]);
  await settings.submitConnect({});
  expect(openExternal).toHaveBeenCalledWith("https://auth.x.ai/start");
  expect(settings.connecting).toMatchObject({ phase: "waiting", loginId: "l1" });
  // Another sign-in's notice changes nothing.
  settings.notification({ method: "account/login/completed", params: { loginId: "other", success: true, error: null, onboardingEntrypoint: null } });
  expect(settings.connecting?.loginId).toBe("l1");
  settings.notification({ method: "account/login/completed", params: { loginId: "l1", success: true, error: null, onboardingEntrypoint: null } });
  expect(settings.connecting).toBeNull();
  await vi.waitFor(() => expect(methods().filter((method) => method === "modelProvider/list")).toHaveLength(2));
});

it("shows a device code, and reports a failed sign-in in the form", async () => {
  const { settings } = setup((method) =>
    method === "account/login/start"
      ? { type: "deviceCode", loginId: "l2", verificationUrl: "https://github.com/login/device", userCode: "ABCD-1234" }
      : undefined);
  await settings.load();
  settings.startConnect(settings.methods.others[1]);
  await settings.submitConnect({});
  expect(settings.connecting).toMatchObject({ code: "ABCD-1234", url: "https://github.com/login/device" });
  settings.notification({ method: "account/login/completed", params: { loginId: "l2", success: false, error: "expired", onboardingEntrypoint: null } });
  expect(settings.connecting).toMatchObject({ phase: "form", error: "expired", code: null });
});

it("stops a sign-in in progress when cancelled, and disconnects a provider", async () => {
  const { settings, calls } = setup((method) =>
    method === "account/login/start" ? { type: "local", loginId: "l3" } : undefined);
  await settings.load();
  settings.startConnect(settings.methods.others[0]);
  await settings.submitConnect({});
  await settings.cancelConnect();
  expect(calls.find(([method]) => method === "account/login/cancel")?.[1]).toEqual({ loginId: "l3" });
  await settings.disconnect("anthropic");
  expect(calls.find(([method]) => method === "account/logout")?.[1]).toEqual({ provider: "anthropic" });
});

it("applies the exact choice written even if the selection changes during the write", async () => {
  const write = deferred<void>();
  const { settings, apply } = setup((method) => method === "config/batchWrite" ? write.promise : undefined);
  await settings.load();
  await settings.reasoning.chooseProvider("anthropic");
  const saving = settings.reasoning.save();
  await settings.reasoning.chooseProvider("openai");
  write.resolve();
  await saving;
  expect(apply).toHaveBeenCalledWith({ provider: "anthropic", model: "claude-sonnet-5", providerChanged: true });
  expect([settings.reasoning.savedProvider, settings.reasoning.savedModel]).toEqual(["anthropic", "claude-sonnet-5"]);
  expect(settings.reasoning.unsaved).toBe(true);
});

it("keeps a failed conversation apply retryable with the provider change intact", async () => {
  const { settings, apply } = setup();
  await settings.load();
  await settings.reasoning.chooseProvider("anthropic");
  apply.mockRejectedValueOnce(new Error("resume failed"));
  await settings.reasoning.save();
  expect(settings.reasoning.error).toBe("resume failed");
  expect(settings.reasoning.unsaved).toBe(true);
  await settings.reasoning.save();
  expect(apply).toHaveBeenCalledTimes(2);
  expect(apply).toHaveBeenLastCalledWith({ provider: "anthropic", model: "claude-sonnet-5", providerChanged: true });
  expect(settings.reasoning.unsaved).toBe(false);
});

it("cancels a login returned after the user cancelled its startup", async () => {
  const login = deferred<unknown>();
  const { settings, calls, openExternal } = setup((method) => method === "account/login/start" ? login.promise : undefined);
  await settings.load();
  settings.startConnect(settings.methods.others[0]);
  const submitting = settings.submitConnect({});
  await settings.cancelConnect();
  login.resolve({ type: "signIn", loginId: "late", authUrl: "https://auth.x.ai/start" });
  await submitting;
  expect(calls).toContainEqual(["account/login/cancel", { loginId: "late" }]);
  expect(openExternal).not.toHaveBeenCalled();
  expect(settings.connecting).toBeNull();
});

it("handles completion delivered before the login startup reply", async () => {
  const login = deferred<unknown>();
  const { settings } = setup((method) => method === "account/login/start" ? login.promise : undefined);
  await settings.load();
  settings.startConnect({
    provider: provider("apple-fm"),
    method: { id: "local", kind: "local", label: "Set up", hint: null, featured: false, fields: [] },
  });
  const submitting = settings.submitConnect({});
  settings.notification({ method: "account/login/completed", params: { loginId: "early", success: false, error: "setup failed", onboardingEntrypoint: null } });
  login.resolve({ type: "local", loginId: "early" });
  await submitting;
  expect(settings.connecting).toMatchObject({ phase: "form", error: "setup failed", loginId: null });
});

it("reports a failed refresh after saving a credential", async () => {
  let refreshFails = false;
  const { settings } = setup((method) => {
    if (method === "account/login/start") return { type: "apiKey" };
    if (method === "modelProvider/list" && refreshFails) return new Error("providers unavailable");
  });
  await settings.load();
  settings.startConnect(settings.methods.featured[0]);
  refreshFails = true;
  await settings.submitConnect({ secret: "key" });
  expect(settings.error).toBe("providers unavailable");
  expect(settings.connecting).toBeNull();
});

it("can restore the original choice after the saved choice failed to apply", async () => {
  const { settings, calls, apply } = setup();
  await settings.load();
  await settings.reasoning.chooseProvider("anthropic");
  apply.mockRejectedValueOnce(new Error("resume failed"));
  await settings.reasoning.save();
  await settings.reasoning.chooseProvider("openai");
  expect(settings.reasoning.unsaved).toBe(true);
  await settings.reasoning.save();
  expect(calls.filter(([method]) => method === "config/batchWrite").at(-1)?.[1]).toMatchObject({
    edits: [
      { keyPath: "model_provider", value: "openai" },
      { keyPath: "model", value: "gpt-6-sol" },
    ],
  });
  expect(apply).toHaveBeenLastCalledWith({ provider: "openai", model: "gpt-6-sol", providerChanged: true });
  expect(settings.reasoning.unsaved).toBe(false);
});

it("reports a failed refresh from a sign-in completion notice", async () => {
  let refreshFails = false;
  const { settings } = setup((method) => {
    if (method === "account/login/start") return { type: "signIn", loginId: "login", authUrl: "https://auth.x.ai/start" };
    if (method === "modelProvider/list" && refreshFails) return new Error("providers unavailable");
  });
  await settings.load();
  settings.startConnect(settings.methods.others[0]);
  await settings.submitConnect({});
  refreshFails = true;
  settings.notification({ method: "account/login/completed", params: { loginId: "login", success: true, error: null, onboardingEntrypoint: null } });
  await vi.waitFor(() => expect(settings.error).toBe("providers unavailable"));
  expect(settings.connecting).toBeNull();
});

it("does not apply another login's early completion to the current login", async () => {
  const login = deferred<unknown>();
  const { settings } = setup((method) => method === "account/login/start" ? login.promise : undefined);
  await settings.load();
  settings.startConnect(settings.methods.others[1]);
  const submitting = settings.submitConnect({});
  settings.notification({ method: "account/login/completed", params: { loginId: "another", success: false, error: "canceled", onboardingEntrypoint: null } });
  login.resolve({ type: "deviceCode", loginId: "current", verificationUrl: "https://github.com/login/device", userCode: "ABCD" });
  await submitting;
  expect(settings.connecting).toMatchObject({ phase: "waiting", loginId: "current", code: "ABCD", error: null });
});

it("the approvals reviewer is Anthropic's Haiku until the settings name another", async () => {
  const { settings, calls } = setup((method, params) =>
    method === "model/list" && params.provider === "anthropic"
      ? { data: [model("claude-haiku-5-5"), model("claude-sonnet-5", { isDefault: true })] }
      : undefined);
  await settings.load();
  expect([settings.reviewer.provider, settings.reviewer.model]).toEqual(["anthropic", "claude-haiku-5-5"]);
  expect(settings.reviewer.unsaved).toBe(false);

  await settings.reviewer.chooseProvider("openai");
  expect(settings.reviewer.model).toBe("gpt-6-sol");
  await settings.reviewer.save();
  expect(calls.find(([method]) => method === "config/batchWrite")?.[1]).toEqual({
    edits: [
      { keyPath: "approvals_reviewer_provider", value: "openai", mergeStrategy: "replace" },
      { keyPath: "approvals_reviewer_model", value: "gpt-6-sol", mergeStrategy: "replace" },
    ],
    reloadUserConfig: true,
  });
  // The reasoning choice is untouched.
  expect([settings.reasoning.provider, settings.reasoning.model]).toEqual(["openai", "gpt-6-sol"]);
});

it("a reviewer provider the settings name without a model takes its default", async () => {
  const { settings } = setup((method) =>
    method === "config/read"
      ? { config: { model_provider: null, model: null, approvals_reviewer_provider: "anthropic", approvals_reviewer_model: null } }
      : undefined);
  await settings.load();
  expect([settings.reviewer.provider, settings.reviewer.model]).toEqual(["anthropic", "claude-sonnet-5"]);
});

it("offers voice on the providers with realtime voice and saves Qwen's model and speaker voice", async () => {
  const { settings, calls, applyVoice } = setup((method) =>
    method === "modelProvider/list" ? { data: VOICE_PROVIDERS } : undefined);
  await settings.load();
  const voice = settings.voice;
  // Connected first; a provider without realtime voice is not offered.
  expect(voice.choosableProviders.map((entry) => entry.id)).toEqual(["qwen", "openai"]);
  expect([voice.provider, voice.model, voice.voice, voice.voices]).toEqual(["openai", null, null, ["marin", "cedar"]]);
  voice.chooseProvider("qwen");
  expect(voice.voices).toEqual(["Tina", "Cindy"]);
  voice.chooseModel("qwen-omni-turbo-realtime");
  voice.chooseVoice("Cherry");
  await voice.save();
  expect(calls.find(([method]) => method === "config/batchWrite")?.[1]).toEqual({
    edits: [
      { keyPath: "voice_provider", value: "qwen", mergeStrategy: "replace" },
      { keyPath: "voice_model", value: "qwen-omni-turbo-realtime", mergeStrategy: "replace" },
      { keyPath: "realtime.voice", value: "Cherry", mergeStrategy: "replace" },
    ],
    reloadUserConfig: true,
  });
  expect(applyVoice).toHaveBeenCalledOnce();
  expect(voice.unsaved).toBe(false);
});

it("reads the saved voice and drops a speaker voice the next model lacks", async () => {
  const { settings } = setup((method) => {
    if (method === "modelProvider/list") return { data: VOICE_PROVIDERS };
    if (method === "config/read") {
      return { config: { voice_provider: "qwen", voice_model: null, realtime: { voice: "Cindy" } } };
    }
    return undefined;
  });
  await settings.load();
  const voice = settings.voice;
  expect([voice.provider, voice.model, voice.voice]).toEqual(["qwen", null, "Cindy"]);
  voice.chooseModel("qwen-omni-turbo-realtime");
  expect(voice.voice).toBeNull();
  // Back on the saved provider, its saved choice returns.
  voice.chooseProvider("openai");
  voice.chooseProvider("qwen");
  expect([voice.model, voice.voice]).toEqual([null, "Cindy"]);
});

it("screen context is off on a fresh config, and turning it on writes it at once and connects voice again", async () => {
  const { settings, calls, applyVoice } = setup();
  await settings.load();
  const voice = settings.voice;
  expect(voice.screenContext).toBe(false);
  await voice.setScreenContext(true);
  expect(calls.filter(([method]) => method === "config/batchWrite").map(([, params]) => params)).toEqual([{
    edits: [{ keyPath: "realtime.screen_context", value: true, mergeStrategy: "replace" }],
    reloadUserConfig: true,
  }]);
  expect(applyVoice).toHaveBeenCalledOnce();
  expect([voice.screenContext, voice.unsaved, voice.error]).toEqual([true, false, null]);
});

it("reads screen context from the settings, and a refused write leaves it as it was", async () => {
  const { settings, calls, applyVoice } = setup((method) => {
    if (method === "config/read") return { config: { realtime: { voice: "marin", screen_context: true } } };
    if (method === "config/batchWrite") return new Error("config.toml is read-only");
    return undefined;
  });
  await settings.load();
  const voice = settings.voice;
  expect([voice.screenContext, voice.voice]).toEqual([true, "marin"]);
  await voice.setScreenContext(false);
  expect(calls.find(([method]) => method === "config/batchWrite")?.[1]).toEqual({
    edits: [{ keyPath: "realtime.screen_context", value: false, mergeStrategy: "replace" }],
    reloadUserConfig: true,
  });
  expect(applyVoice).not.toHaveBeenCalled();
  expect([voice.screenContext, voice.error, voice.saving]).toEqual([true, "config.toml is read-only", false]);
});

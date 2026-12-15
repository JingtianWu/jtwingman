import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Client } from "../client";
import type { ServerNotification } from "../protocol/ServerNotification";
import { PRESENTATION_CHANGED } from "../menus/menu-surface";
import { showSettingsDialog } from "./settings-dialog";

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0));
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.getAnimations = () => [];
});

afterEach(async () => {
  document.body.replaceChildren();
  await new Promise((resolve) => setTimeout(resolve, 0));
  vi.unstubAllGlobals();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  Reflect.deleteProperty(Element.prototype, "getAnimations");
});

const PROVIDERS = [
  {
    id: "anthropic", name: "Anthropic", usesCommand: false, voice: null,
    credentials: [{ profileId: "anthropic:default", kind: "apiKey", label: null, state: "expired", unusableUntil: null }],
    connectMethods: [{ id: "api-key", kind: "apiKey", label: "API key", hint: "From the Claude Console", featured: true, fields: [] }],
  },
  {
    id: "microsoft-foundry", name: "Microsoft Foundry", usesCommand: false, voice: null, credentials: [],
    connectMethods: [{
      id: "microsoft-foundry-apikey", kind: "apiKey", label: "Microsoft Foundry (API key)", hint: null, featured: false,
      fields: [{ id: "endpoint", label: "Endpoint URL", optional: false }, { id: "modelName", label: "Model name", optional: true }],
    }],
  },
];

function open(loginResponse: unknown = { type: "apiKey" }, providers: unknown[] = PROVIDERS) {
  const calls: Array<[string, unknown]> = [];
  const request = vi.fn(async (method: string, params: unknown) => {
    calls.push([method, params]);
    if (method === "config/read") return { config: { model_provider: "anthropic", model: "claude-opus-5" } };
    if (method === "modelProvider/list") return { data: providers };
    if (method === "model/list") return { data: [{ id: "claude-opus-5", displayName: "Claude Opus 5", hidden: false, isDefault: true }] };
    if (method === "account/login/start") return loginResponse;
    return {};
  });
  let receive: ((notification: ServerNotification) => void) | null = null;
  const closed = showSettingsDialog({
    client: { request } as unknown as Client,
    apply: async () => {},
    applyVoice: async () => {},
    openExternal: () => {},
    listen: (handler) => {
      receive = handler;
      return () => {
        receive = null;
      };
    },
  });
  return { calls, closed, listening: () => receive !== null };
}

const done = () =>
  [...dialog().querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent?.trim() === "Done")!.click();
const dialog = () => document.querySelector<HTMLDialogElement>("dialog.jt-modal--settings")!;
const text = () => dialog().textContent?.replace(/\s+/g, " ") ?? "";

it("shows the reasoning choice, the connected providers and the ways to connect", async () => {
  const { listening, closed } = open();
  await vi.waitFor(() => expect(text()).toContain("Reasoning model"));
  expect(dialog().open).toBe(true);
  expect(listening()).toBe(true);
  const [providerSelect, modelSelect] = dialog().querySelectorAll("select");
  expect(providerSelect.value).toBe("anthropic");
  expect(modelSelect.value).toBe("claude-opus-5");
  // The connected provider and its expired key; the common way first, the rest folded away.
  expect(text()).toContain("API key · expired");
  expect(text()).toContain("Anthropic · API key");
  const more = dialog().querySelector<HTMLDetailsElement>("details.settings-more")!;
  expect(more.open).toBe(false);
  expect(more.textContent).toContain("Microsoft Foundry (API key)");
  done();
  await closed;
});

it("connects through a way with its fields, and stops listening when closed", async () => {
  const { calls, closed, listening } = open();
  await vi.waitFor(() => expect(text()).toContain("Other ways to connect"));
  const foundry = [...dialog().querySelectorAll<HTMLButtonElement>("details .settings-row button")][0];
  foundry.click();
  await vi.waitFor(() => expect(dialog().querySelector("form.settings-connect")).not.toBeNull());
  const form = dialog().querySelector<HTMLFormElement>("form.settings-connect")!;
  form.querySelector<HTMLInputElement>('input[name="secret"]')!.value = "azure-key";
  form.querySelector<HTMLInputElement>('input[name="field:endpoint"]')!.value = "https://res.openai.azure.com";
  form.dispatchEvent(new Event("submit", { cancelable: true }));
  await vi.waitFor(() => expect(calls.some(([method]) => method === "account/login/start")).toBe(true));
  expect(calls.find(([method]) => method === "account/login/start")?.[1]).toEqual({
    type: "apiKey", provider: "microsoft-foundry", apiKey: "azure-key",
    connectMethod: "microsoft-foundry-apikey", fields: { endpoint: "https://res.openai.azure.com" },
  });
  await vi.waitFor(() => expect(dialog().querySelector("form")).toBeNull());
  done();
  await closed;
  await vi.waitFor(() => expect(listening()).toBe(false));
});


it("keeps a browser sign-in alive while the HUD is collapsed and allows explicit cancellation", async () => {
  const { calls, closed, listening } = open(
    { type: "signIn", loginId: "browser", authUrl: "https://auth.example/start" },
    [{ ...PROVIDERS[0], connectMethods: [{ id: "sign-in", kind: "signIn", label: "Sign in", hint: "", featured: true, fields: [] }] }],
  );
  await vi.waitFor(() => expect(text()).toContain("Reasoning model"));
  dialog().querySelector<HTMLButtonElement>(".settings-section:last-of-type .settings-row button")!.click();
  const form = dialog().querySelector<HTMLFormElement>("form")!;
  form.dispatchEvent(new Event("submit", { cancelable: true }));
  await vi.waitFor(() => expect(text()).toContain("Finish signing in in your browser"));
  document.dispatchEvent(new CustomEvent(PRESENTATION_CHANGED, { detail: { panelsOpen: false } }));
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(listening()).toBe(true);
  expect(calls.some(([method]) => method === "account/login/cancel")).toBe(false);
  document.dispatchEvent(new CustomEvent(PRESENTATION_CHANGED, { detail: { panelsOpen: true } }));
  expect(text()).toContain("Finish signing in in your browser");
  [...dialog().querySelectorAll<HTMLButtonElement>("form button")].find((button) => button.textContent?.trim() === "Cancel")!.click();
  expect(calls).toContainEqual(["account/login/cancel", { loginId: "browser" }]);
  done();
  await closed;
});

it("offers voice's provider, model and speaker voice", async () => {
  const qwen = {
    ...PROVIDERS[0], id: "qwen", name: "Qwen Cloud",
    voice: {
      models: ["qwen3.8-omni-flash-realtime"],
      defaultModel: "qwen3.8-omni-flash-realtime",
      voicesByModel: { "qwen3.8-omni-flash-realtime": ["Tina", "Cindy"] },
    },
  };
  const { closed } = open({ type: "apiKey" }, [...PROVIDERS, qwen]);
  await vi.waitFor(() => expect(text()).toContain("Use this voice"));
  const section = [...dialog().querySelectorAll(".settings-section")]
    .find((element) => element.querySelector(".settings-section__title")?.textContent === "Voice")!;
  const selects = () => section.querySelectorAll("select");
  // The settings name OpenAI, which this list lacks: it stays visible as itself.
  expect([...selects()[0].options].map((option) => option.textContent?.trim()))
    .toEqual(["Qwen Cloud (connected)", "openai"]);
  expect(selects()[0].value).toBe("openai");
  selects()[0].value = "qwen";
  selects()[0].dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(selects()[1].disabled).toBe(false));
  const [, modelSelect, voiceSelect] = selects();
  expect([...modelSelect.options].map((option) => option.textContent?.trim()))
    .toEqual(["Default (qwen3.8-omni-flash-realtime)", "qwen3.8-omni-flash-realtime"]);
  expect([...voiceSelect.options].map((option) => option.textContent?.trim())).toEqual(["Provider default", "Tina", "Cindy"]);
  done();
  await closed;
});

it("the voice page switches screen awareness and saves it", async () => {
  const { calls, closed } = open();
  await vi.waitFor(() => expect(text()).toContain("Use this voice"));
  const section = [...dialog().querySelectorAll(".settings-section")]
    .find((element) => element.querySelector(".settings-section__title")?.textContent === "Voice")!;
  const toggle = section.querySelector<HTMLInputElement>('input[type="checkbox"][role="switch"]')!;
  const row = toggle.closest("label")!;
  // Off on settings that do not name it, and it says where it applies.
  expect(toggle.checked).toBe(false);
  expect(row.textContent?.replace(/\s+/g, " ")).toContain("Show JT your screens");
  expect(row.textContent).toContain("OpenAI voice only for now.");
  row.querySelector<HTMLElement>(".settings-row__copy")!.click();
  await vi.waitFor(() => expect(calls.some(([method]) => method === "config/batchWrite")).toBe(true));
  expect(calls.find(([method]) => method === "config/batchWrite")?.[1]).toEqual({
    edits: [{ keyPath: "realtime.screen_context", value: true, mergeStrategy: "replace" }],
    reloadUserConfig: true,
  });
  await vi.waitFor(() => expect(toggle.disabled).toBe(false));
  expect(toggle.checked).toBe(true);
  done();
  await closed;
});

it("enters a secret field like the key, never showing its value", async () => {
  const bedrock = {
    id: "amazon-bedrock", name: "Amazon Bedrock", usesCommand: false, voice: null, credentials: [],
    connectMethods: [{
      id: "amazon-bedrock-access-keys", kind: "apiKey", label: "AWS access keys", hint: null, featured: false,
      fields: [
        { id: "accessKeyId", label: "Access key ID", optional: false, secret: false },
        { id: "sessionToken", label: "Session token", optional: true, secret: true },
      ],
    }],
  };
  const { calls, closed } = open({ type: "apiKey" }, [PROVIDERS[0], bedrock]);
  await vi.waitFor(() => expect(text()).toContain("Other ways to connect"));
  dialog().querySelector<HTMLButtonElement>("details .settings-row button")!.click();
  await vi.waitFor(() => expect(dialog().querySelector("form.settings-connect")).not.toBeNull());
  const form = dialog().querySelector<HTMLFormElement>("form.settings-connect")!;
  const input = (id: string) => form.querySelector<HTMLInputElement>(`input[name="field:${id}"]`)!;
  expect([input("accessKeyId").type, input("sessionToken").type, input("sessionToken").autocomplete])
    .toEqual(["text", "password", "off"]);
  form.querySelector<HTMLInputElement>('input[name="secret"]')!.value = "aws-secret";
  input("accessKeyId").value = "AKID";
  input("sessionToken").value = "session-token-value";
  // The HUD never puts the value into the page itself.
  expect(input("sessionToken").getAttribute("value")).toBeNull();
  form.dispatchEvent(new Event("submit", { cancelable: true }));
  await vi.waitFor(() => expect(calls.some(([method]) => method === "account/login/start")).toBe(true));
  expect(calls.find(([method]) => method === "account/login/start")?.[1]).toEqual({
    type: "apiKey", provider: "amazon-bedrock", apiKey: "aws-secret", connectMethod: "amazon-bedrock-access-keys",
    fields: { accessKeyId: "AKID", sessionToken: "session-token-value" },
  });
  await vi.waitFor(() => expect(dialog().querySelector("form")).toBeNull());
  expect(dialog().innerHTML).not.toContain("session-token-value");
  done();
  await closed;
});

it("says which plan and region a key is for, and when none was chosen", async () => {
  const qwen = {
    id: "qwen", name: "Qwen Cloud", usesCommand: false, voice: null, connectMethods: [],
    credentials: [
      {
        profileId: "qwen:china", kind: "apiKey", label: null, state: "ready", unusableUntil: null,
        endpoint: { label: "Coding Plan API Key for China (subscription)", chosen: true },
      },
      {
        profileId: "qwen:pasted", kind: "token", label: null, state: "ready", unusableUntil: null,
        endpoint: { label: "Coding Plan API Key for Global/Intl (subscription)", chosen: false },
      },
    ],
  };
  const { closed } = open({ type: "apiKey" }, [...PROVIDERS, qwen]);
  await vi.waitFor(() => expect(text()).toContain("Qwen Cloud"));
  expect(text()).toContain("API key · Coding Plan API Key for China (subscription)");
  expect(text()).toContain("Token · no plan or region chosen, so Coding Plan API Key for Global/Intl (subscription)");
  done();
  await closed;
});

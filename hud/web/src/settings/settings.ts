// The Models settings: the reasoning provider and model, voice's provider, model and speaker voice,
// and each provider's connections, the common ways to connect first.
import type { Client } from "../client";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { AccountLoginCompletedNotification } from "../protocol/v2/AccountLoginCompletedNotification";
import type { LocalConfigReadResponse } from "../protocol/v2/LocalConfigReadResponse";
import type { LocalLoginAccountParams } from "../protocol/v2/LocalLoginAccountParams";
import type { LoginAccountResponse } from "../protocol/v2/LoginAccountResponse";
import type { Model } from "../protocol/v2/Model";
import type { ModelListResponse } from "../protocol/v2/ModelListResponse";
import type { ModelProviderConnectMethod } from "../protocol/v2/ModelProviderConnectMethod";
import type { ModelProviderListResponse } from "../protocol/v2/ModelProviderListResponse";
import type { ModelProviderSummary } from "../protocol/v2/ModelProviderSummary";
import type { ModelProviderVoice } from "../protocol/v2/ModelProviderVoice";

/// The provider JT uses when the settings name none.
export const DEFAULT_PROVIDER = "openai";

/// What the user entered for a way to connect.
export type ConnectEntry = {
  /// The key or token, for those ways.
  secret?: string;
  fields?: Record<string, string>;
  /// How long a pasted token lasts, such as `365d`.
  expiresIn?: string;
};

/// A connection being made: its form, then its sign-in while the user finishes it elsewhere.
export type Connecting = {
  provider: ModelProviderSummary;
  method: ModelProviderConnectMethod;
  phase: "form" | "sending" | "waiting";
  loginId: string | null;
  /// The page the user opens, and the code to enter there, for a sign-in finished elsewhere.
  url: string | null;
  code: string | null;
  error: string | null;
};

/// What a saved choice changed, for the open conversation.
export type AppliedChoice = { provider: string; model: string | null; providerChanged: boolean };

/// A method of one provider, as listed.
export type ProviderMethod = { provider: ModelProviderSummary; method: ModelProviderConnectMethod };

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/// Where the settings keep one model choice, and what it is when they name none.
export type ChoiceSetting = {
  providerKey: "model_provider" | "approvals_reviewer_provider";
  modelKey: "model" | "approvals_reviewer_model";
  defaultProvider: string;
  /// The model when the settings name no provider either; else the provider's default.
  defaultModel: string | null;
};

export const REASONING_CHOICE: ChoiceSetting = {
  providerKey: "model_provider",
  modelKey: "model",
  defaultProvider: DEFAULT_PROVIDER,
  defaultModel: null,
};

/// The approvals reviewer's model; Anthropic's Haiku when the settings name none.
export const REVIEWER_CHOICE: ChoiceSetting = {
  providerKey: "approvals_reviewer_provider",
  modelKey: "approvals_reviewer_model",
  defaultProvider: "anthropic",
  defaultModel: "claude-haiku-5-5",
};

/// Voice's provider, model and speaker voice, from the providers' voice catalogs: a model or
/// voice left unset is the provider's default. Also screen context: every display's screenshot
/// with each of the user's turns, off unless the settings turn it on.
export class VoiceChoice {
  savedProvider = DEFAULT_PROVIDER;
  savedModel: string | null = null;
  savedVoice: string | null = null;
  provider = DEFAULT_PROVIDER;
  model: string | null = null;
  voice: string | null = null;
  screenContext = false;
  saving = false;
  error: string | null = null;

  constructor(
    private changed: () => void,
    private providers: () => ModelProviderSummary[],
    private write: (edits: { keyPath: string; value: string | boolean | null }[]) => Promise<void>,
    private apply: () => Promise<void>,
  ) {}

  load(config: LocalConfigReadResponse["config"]): void {
    const value = config["realtime"];
    const realtime = value && typeof value === "object" && !Array.isArray(value) ? value : null;
    const voice = realtime?.["voice"];
    this.savedProvider = config.voice_provider ?? DEFAULT_PROVIDER;
    this.savedModel = config.voice_model ?? null;
    this.savedVoice = typeof voice === "string" ? voice : null;
    this.screenContext = realtime?.["screen_context"] === true;
    this.provider = this.savedProvider;
    this.model = this.savedModel;
    this.voice = this.savedVoice;
  }

  /// The providers with realtime voice, those JT can reach first.
  get choosableProviders(): ModelProviderSummary[] {
    const voiced = this.providers().filter((provider) => provider.voice !== null);
    const ready = (provider: ModelProviderSummary) =>
      provider.usesCommand || provider.credentials.length > 0;
    return [...voiced.filter(ready), ...voiced.filter((provider) => !ready(provider))];
  }

  get catalog(): ModelProviderVoice | null {
    return this.providers().find((provider) => provider.id === this.provider)?.voice ?? null;
  }

  /// The voices of the model voice would use: the chosen one, else the provider's default.
  get voices(): string[] {
    const catalog = this.catalog;
    if (!catalog) return [];
    return catalog.voicesByModel[this.model ?? catalog.defaultModel] ?? [];
  }

  chooseProvider(provider: string): void {
    if (provider === this.provider) return;
    const saved = provider === this.savedProvider;
    this.provider = provider;
    this.model = saved ? this.savedModel : null;
    this.voice = saved ? this.savedVoice : null;
    this.changed();
  }

  /// A voice the new model does not offer goes back to the provider's default.
  chooseModel(model: string | null): void {
    this.model = model;
    if (this.voice !== null && !this.voices.includes(this.voice)) this.voice = null;
    this.changed();
  }

  chooseVoice(voice: string | null): void {
    this.voice = voice;
    this.changed();
  }

  get unsaved(): boolean {
    return this.provider !== this.savedProvider || this.model !== this.savedModel || this.voice !== this.savedVoice;
  }

  /// Writes the choice to the settings; voice takes it when it connects again.
  async save(): Promise<void> {
    if (!this.unsaved || this.saving) return;
    this.saving = true;
    this.error = null;
    this.changed();
    try {
      await this.write([
        { keyPath: "voice_provider", value: this.provider },
        { keyPath: "voice_model", value: this.model },
        { keyPath: "realtime.voice", value: this.voice },
      ]);
      this.savedProvider = this.provider;
      this.savedModel = this.model;
      this.savedVoice = this.voice;
      await this.apply();
    } catch (error) {
      this.error = errorMessage(error);
    } finally {
      this.saving = false;
      this.changed();
    }
  }

  /// Writes screen context on or off at once; voice takes it when it connects again.
  async setScreenContext(on: boolean): Promise<void> {
    if (on === this.screenContext || this.saving) return;
    this.saving = true;
    this.error = null;
    this.changed();
    try {
      await this.write([{ keyPath: "realtime.screen_context", value: on }]);
      this.screenContext = on;
      await this.apply();
    } catch (error) {
      this.error = errorMessage(error);
    } finally {
      this.saving = false;
      this.changed();
    }
  }
}

/// One provider and model chosen in the settings: the saved choice and the one being edited.
export class ModelChoice {
  savedProvider: string;
  savedModel: string | null;
  provider: string;
  model: string | null;
  models: Model[] = [];
  modelsError: string | null = null;
  saving = false;
  error: string | null = null;
  /// Each list request's turn: a later choice of provider wins over an earlier answer.
  private modelsRequest = 0;
  private pendingApply: AppliedChoice | null = null;

  constructor(
    private client: Client,
    private changed: () => void,
    private setting: ChoiceSetting,
    private apply: (choice: AppliedChoice) => Promise<void>,
  ) {
    this.savedProvider = setting.defaultProvider;
    this.savedModel = setting.defaultModel;
    this.provider = this.savedProvider;
    this.model = this.savedModel;
  }

  /// Takes the choice the settings hold.
  async load(config: LocalConfigReadResponse["config"]): Promise<void> {
    const provider = config[this.setting.providerKey] ?? null;
    this.savedProvider = provider ?? this.setting.defaultProvider;
    this.savedModel = config[this.setting.modelKey] ?? (provider === null ? this.setting.defaultModel : null);
    this.provider = this.savedProvider;
    this.model = this.savedModel;
    await this.loadModels();
  }

  /// Lists the chosen provider's models again, as after a connection changed.
  async loadModels(): Promise<void> {
    const turn = ++this.modelsRequest;
    const provider = this.provider;
    this.models = [];
    this.modelsError = null;
    this.changed();
    try {
      const list = await this.client.request<ModelListResponse>("model/list", { provider });
      if (turn !== this.modelsRequest) return;
      this.models = list.data.filter((model) => !model.hidden);
      // The model kept is one the provider lists: the chosen one, else its default.
      if (!this.models.some((model) => model.id === this.model)) {
        this.model = (this.models.find((model) => model.isDefault) ?? this.models[0])?.id ?? null;
      }
    } catch (error) {
      if (turn !== this.modelsRequest) return;
      this.modelsError = errorMessage(error);
      this.model = null;
    }
    this.changed();
  }

  async chooseProvider(provider: string): Promise<void> {
    if (provider === this.provider) return;
    this.provider = provider;
    this.model = provider === this.savedProvider ? this.savedModel : null;
    await this.loadModels();
  }

  chooseModel(model: string): void {
    this.model = model;
    this.changed();
  }

  get unsaved(): boolean {
    return this.pendingApply !== null || this.provider !== this.savedProvider || this.model !== this.savedModel;
  }

  /// Writes the choice to the settings and applies it to the open conversation.
  async save(): Promise<void> {
    if (!this.unsaved || this.saving || this.model === null) return;
    const choice = {
      provider: this.provider,
      model: this.model,
      providerChanged: this.provider !== this.savedProvider || this.pendingApply?.providerChanged === true,
    };
    this.saving = true;
    this.error = null;
    this.changed();
    try {
      await this.client.request("config/batchWrite", {
        edits: [
          { keyPath: this.setting.providerKey, value: choice.provider, mergeStrategy: "replace" },
          { keyPath: this.setting.modelKey, value: choice.model, mergeStrategy: "replace" },
        ],
        reloadUserConfig: true,
      });
      this.savedProvider = choice.provider;
      this.savedModel = choice.model;
      this.pendingApply = choice;
      await this.apply(choice);
      this.pendingApply = null;
    } catch (error) {
      this.error = errorMessage(error);
    } finally {
      this.saving = false;
      this.changed();
    }
  }
}

export class ModelSettings {
  providers: ModelProviderSummary[] = [];
  /// The reasoning model, and the approvals reviewer's.
  reasoning: ModelChoice;
  reviewer: ModelChoice;
  voice: VoiceChoice;
  loading = true;
  error: string | null = null;
  connecting: Connecting | null = null;
  private loginCompletions = new Map<string, AccountLoginCompletedNotification>();

  constructor(
    private client: Client,
    private onChange: () => void,
    apply: (choice: AppliedChoice) => Promise<void>,
    private openExternal: (url: string) => void,
    applyVoice: () => Promise<void>,
  ) {
    this.reasoning = new ModelChoice(client, () => this.changed(), REASONING_CHOICE, apply);
    // config/batchWrite refreshes the reviewer in loaded conversations.
    this.reviewer = new ModelChoice(client, () => this.changed(), REVIEWER_CHOICE, async () => {});
    this.voice = new VoiceChoice(
      () => this.changed(),
      () => this.providers,
      async (edits) => {
        await client.request("config/batchWrite", {
          edits: edits.map((edit) => ({ ...edit, mergeStrategy: "replace" })),
          reloadUserConfig: true,
        });
      },
      applyVoice,
    );
  }

  private changed(): void {
    this.onChange();
  }

  /// A choice is being written.
  get saving(): boolean {
    return this.reasoning.saving || this.reviewer.saving || this.voice.saving;
  }

  async load(): Promise<void> {
    this.loading = true;
    this.changed();
    try {
      const [config] = await Promise.all([
        this.client.request<LocalConfigReadResponse>("config/read", {}),
        this.loadProviders(),
      ]);
      await Promise.all([this.reasoning.load(config.config), this.reviewer.load(config.config)]);
      this.voice.load(config.config);
    } catch (error) {
      this.error = errorMessage(error);
    } finally {
      this.loading = false;
      this.changed();
    }
  }

  private async loadProviders(): Promise<void> {
    const list = await this.client.request<ModelProviderListResponse>("modelProvider/list", {});
    this.providers = list.data;
  }

  /// The providers JT can reach now: those with credentials or a command, then the rest.
  get choosableProviders(): ModelProviderSummary[] {
    const ready = (provider: ModelProviderSummary) =>
      provider.usesCommand || provider.credentials.length > 0;
    return [...this.providers.filter(ready), ...this.providers.filter((provider) => !ready(provider))];
  }

  /// Providers with credentials JT keeps.
  get connected(): ModelProviderSummary[] {
    return this.providers.filter((provider) => provider.credentials.length > 0);
  }

  /// The common ways to connect, across providers, and the rest.
  get methods(): { featured: ProviderMethod[]; others: ProviderMethod[] } {
    const all = this.providers.flatMap((provider) =>
      provider.connectMethods.map((method) => ({ provider, method })));
    return {
      featured: all.filter(({ method }) => method.featured),
      others: all.filter(({ method }) => !method.featured),
    };
  }

  /// Removes every credential JT keeps for the provider.
  async disconnect(provider: string): Promise<void> {
    this.error = null;
    try {
      await this.client.request("account/logout", { provider });
      await this.refresh();
    } catch (error) {
      this.error = errorMessage(error);
      this.changed();
    }
  }

  private async refresh(): Promise<void> {
    try {
      await this.loadProviders();
      await Promise.all([this.reasoning.loadModels(), this.reviewer.loadModels()]);
    } catch (error) {
      this.error = errorMessage(error);
    } finally {
      this.changed();
    }
  }

  startConnect(entry: ProviderMethod): void {
    if (this.connecting?.phase === "waiting" || this.connecting?.phase === "sending") return;
    this.connecting = {
      ...entry, phase: "form", loginId: null, url: null, code: null, error: null,
    };
    this.changed();
  }

  private loginParams(connecting: Connecting, entry: ConnectEntry): LocalLoginAccountParams {
    const provider = connecting.provider.id;
    const connectMethod = connecting.method.id;
    const fields = Object.fromEntries(
      Object.entries(entry.fields ?? {})
        .map(([id, value]) => [id, value.trim()])
        .filter(([, value]) => value !== ""),
    );
    switch (connecting.method.kind) {
      case "apiKey":
        return { type: "apiKey", provider, apiKey: (entry.secret ?? "").trim(), connectMethod, fields };
      case "token":
        return {
          type: "token", provider, token: (entry.secret ?? "").trim(), connectMethod,
          expiresIn: entry.expiresIn?.trim() || null,
        };
      case "signIn":
        return { type: "signIn", provider };
      case "deviceCode":
        return { type: "deviceCode", provider };
      case "local":
        return { type: "local", provider };
      case "cloud":
        return { type: "cloud", provider, connectMethod, fields };
    }
  }

  /// Sends what the user entered; a sign-in then waits for the backend's end notice.
  async submitConnect(entry: ConnectEntry): Promise<void> {
    const connecting = this.connecting;
    if (!connecting || connecting.phase !== "form") return;
    connecting.phase = "sending";
    connecting.error = null;
    this.loginCompletions.clear();
    this.changed();
    let response: LoginAccountResponse;
    try {
      response = await this.client.request<LoginAccountResponse>(
        "account/login/start", this.loginParams(connecting, entry));
    } catch (error) {
      if (this.connecting === connecting) {
        connecting.phase = "form";
        connecting.error = errorMessage(error);
        this.changed();
      }
      return;
    }
    if (this.connecting !== connecting) {
      if ("loginId" in response) {
        await this.client.request("account/login/cancel", { loginId: response.loginId }).catch(() => undefined);
      }
      return;
    }
    switch (response.type) {
      case "apiKey":
      case "token":
        this.connecting = null;
        await this.refresh();
        return;
      case "signIn":
        connecting.loginId = response.loginId;
        connecting.url = response.authUrl;
        this.openExternal(response.authUrl);
        break;
      case "deviceCode":
        connecting.loginId = response.loginId;
        connecting.url = response.verificationUrl;
        connecting.code = response.userCode;
        break;
      case "local":
        connecting.loginId = response.loginId;
        break;
      case "cloud":
        connecting.loginId = response.loginId;
        connecting.url = response.verificationUrl;
        connecting.code = response.userCode;
        break;
    }
    connecting.phase = "waiting";
    const completed = connecting.loginId === null ? undefined : this.loginCompletions.get(connecting.loginId);
    this.loginCompletions.clear();
    if (completed) this.notification({ method: "account/login/completed", params: completed });
    this.changed();
  }

  /// Leaves the form, or stops the sign-in in progress.
  async cancelConnect(): Promise<void> {
    const connecting = this.connecting;
    if (!connecting) return;
    this.connecting = null;
    this.changed();
    if (connecting.loginId) {
      await this.client.request("account/login/cancel", { loginId: connecting.loginId }).catch(() => undefined);
    }
  }

  /// The backend's account notices: a sign-in ended, or credentials changed elsewhere.
  notification(notification: ServerNotification): void {
    if (notification.method === "account/login/completed") {
      const connecting = this.connecting;
      if (connecting?.phase === "sending" && notification.params.loginId !== null) {
        this.loginCompletions.set(notification.params.loginId, notification.params);
        return;
      }
      if (!connecting || connecting.loginId === null || notification.params.loginId !== connecting.loginId) {
        return;
      }
      if (notification.params.success) {
        this.connecting = null;
        void this.refresh();
      } else {
        connecting.phase = "form";
        connecting.loginId = null;
        connecting.url = null;
        connecting.code = null;
        connecting.error = notification.params.error ?? "The sign-in did not finish";
      }
      this.changed();
    } else if (notification.method === "account/updated") {
      void this.loadProviders().then(() => this.changed(), () => undefined);
    }
  }
}

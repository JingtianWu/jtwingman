// The Models dialog: the reasoning provider and model, voice's provider, model and speaker voice
// and its screen context switch, the providers JT is connected to, and the ways to connect, the common ones first and the rest
// under "Other ways to connect".
import { html, nothing, type TemplateResult } from "lit";
import { live } from "lit/directives/live.js";
import type { Client } from "../client";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import type { ServerNotification } from "../protocol/ServerNotification";
import type { ModelProviderCredential } from "../protocol/v2/ModelProviderCredential";
import type { ModelProviderSummary } from "../protocol/v2/ModelProviderSummary";
import {
  type AppliedChoice, type Connecting, type ModelChoice, ModelSettings, type ProviderMethod, type VoiceChoice,
} from "./settings.ts";

export type SettingsDialogOptions = {
  client: Client;
  /// Applies a saved choice to the open conversation.
  apply: (choice: AppliedChoice) => Promise<void>;
  /// Connects voice again on a saved voice choice.
  applyVoice: () => Promise<void>;
  openExternal: (url: string) => void;
  /// Hands the dialog the backend's notifications while it is open; returns the unhook.
  listen: (receive: (notification: ServerNotification) => void) => () => void;
};

const STATE_WORDS: Record<ModelProviderCredential["state"], string> = {
  ready: "",
  coolingDown: "cooling down",
  disabled: "disabled",
  expired: "expired",
  unsupported: "no longer supported: add an API key, or choose another provider",
};

const KIND_WORDS: Record<ModelProviderCredential["kind"], string> = {
  apiKey: "API key",
  token: "Token",
  oauth: "Signed in",
};

/// The plan and region a credential is for, when its provider has several.
function endpointText(endpoint: ModelProviderCredential["endpoint"]): string | null {
  if (!endpoint) return null;
  return endpoint.chosen ? endpoint.label : `no plan or region chosen, so ${endpoint.label}`;
}

function credentialText(credential: ModelProviderCredential): string {
  const parts = [
    KIND_WORDS[credential.kind], credential.label, endpointText(credential.endpoint), STATE_WORDS[credential.state],
  ];
  return parts.filter((part) => part).join(" · ");
}

function submitLabel(connecting: Connecting): string {
  switch (connecting.method.kind) {
    case "apiKey":
    case "token":
      return "Save";
    case "signIn":
      return "Sign in";
    case "deviceCode":
      return "Get a code";
    case "local":
      return "Set up";
    case "cloud":
      return "Connect";
  }
}

let settingsOpen = false;

/// Opens the Models dialog; one at a time.
export function showSettingsDialog(options: SettingsDialogOptions): Promise<void> {
  if (settingsOpen) return Promise.resolve();
  settingsOpen = true;
  return withPromiseModalHost<void>(undefined, (modal) => {
    const { finish, render } = modal;
    let otherFilter = "";
    const settings: ModelSettings = new ModelSettings(
      options.client,
      () => paint(),
      options.apply,
      options.openExternal,
      options.applyVoice,
    );
    const unlisten = options.listen((notification) => settings.notification(notification));
    modal.onClosed = () => {
      unlisten();
      settingsOpen = false;
    };

    const close = () => {
      // A pending operation owns its result. Browser sign-in leaves the HUD temporarily;
      // the modal already suspends its dim while collapsed and restores it on return.
      if (settings.saving || (settings.connecting && settings.connecting.phase !== "form")) return;
      void settings.cancelConnect();
      finish();
    };

    function onConnectSubmit(event: Event) {
      event.preventDefault();
      const form = event.currentTarget as HTMLFormElement;
      const data = new FormData(form);
      const fields: Record<string, string> = {};
      for (const [name, value] of data.entries()) {
        if (name.startsWith("field:")) fields[name.slice("field:".length)] = String(value);
      }
      void settings.submitConnect({
        secret: data.get("secret")?.toString(),
        expiresIn: data.get("expiresIn")?.toString(),
        fields,
      });
    }

    function renderConnectForm(connecting: Connecting): TemplateResult {
      const { method, provider } = connecting;
      const busy = connecting.phase !== "form";
      const secret = method.kind === "apiKey" || method.kind === "token";
      return html`
        <form class="settings-connect" @submit=${onConnectSubmit}>
          <div class="settings-connect__title">${provider.name} · ${method.label}</div>
          ${method.hint ? html`<div class="settings-muted">${method.hint}</div>` : nothing}
          ${
            secret
              ? html`<label class="field">
                  <span>${method.kind === "token" ? "Token" : "API key"}</span>
                  <input name="secret" type="password" autocomplete="off" spellcheck="false"
                    ?disabled=${busy} autofocus required />
                </label>`
              : nothing
          }
          ${method.kind === "token"
            ? html`<label class="field">
                <span>Lasts (optional, such as 365d or 12h)</span>
                <input name="expiresIn" type="text" autocomplete="off" spellcheck="false" ?disabled=${busy} />
              </label>`
            : nothing}
          ${method.fields.map(
            // A secret field is masked, as the key is; neither is ever filled in from a value.
            (field) => html`<label class="field">
              <span>${field.label}${field.optional ? " (optional)" : ""}</span>
              <input name=${`field:${field.id}`} type=${field.secret ? "password" : "text"} autocomplete="off"
                spellcheck="false" ?disabled=${busy} ?required=${!field.optional} />
            </label>`,
          )}
          ${connecting.phase === "waiting" ? renderWaiting(connecting) : nothing}
          ${connecting.error
            ? html`<div class="exec-approval-error" role="alert">${connecting.error}</div>`
            : nothing}
          <div class="exec-approval-actions">
            ${connecting.phase === "waiting"
              ? nothing
              : html`<button type="submit" class="btn primary" ?disabled=${busy}>${submitLabel(connecting)}</button>`}
            <button type="button" class="btn" @click=${() => void settings.cancelConnect()}>Cancel</button>
          </div>
        </form>
      `;
    }

    function renderWaiting(connecting: Connecting): TemplateResult {
      const text =
        connecting.code !== null
          ? "Enter this code on the page, then come back:"
          : connecting.method.kind === "local"
            ? "Setting up…"
            : connecting.url !== null
              ? "Finish signing in in your browser."
              : "Connecting…";
      return html`
        <div class="settings-waiting" role="status">
          <div>${text}</div>
          ${connecting.code !== null ? html`<div class="settings-code">${connecting.code}</div>` : nothing}
          ${connecting.url !== null
            ? html`<button type="button" class="btn" @click=${() => options.openExternal(connecting.url!)}>
                Open the page
              </button>`
            : nothing}
        </div>
      `;
    }

    function renderMethodRow({ provider, method }: ProviderMethod, withProvider: boolean): TemplateResult {
      return html`
        <div class="settings-row">
          <div class="settings-row__copy">
            <div>${withProvider ? `${provider.name} · ${method.label}` : method.label}</div>
            ${method.hint ? html`<div class="settings-muted">${method.hint}</div>` : nothing}
          </div>
          <button type="button" class="btn" ?disabled=${settings.connecting !== null}
            @click=${() => settings.startConnect({ provider, method })}>Connect</button>
        </div>
      `;
    }

    function renderOthers(others: ProviderMethod[]): TemplateResult {
      const filter = otherFilter.trim().toLowerCase();
      const shown = others.filter(({ provider, method }) =>
        !filter || `${provider.name} ${method.label}`.toLowerCase().includes(filter));
      const byProvider = new Map<string, ProviderMethod[]>();
      for (const entry of shown) {
        byProvider.set(entry.provider.id, [...(byProvider.get(entry.provider.id) ?? []), entry]);
      }
      return html`
        <details class="settings-more">
          <summary>Other ways to connect</summary>
          <input class="settings-filter" type="search" placeholder="Find a provider" aria-label="Find a provider"
            autocomplete="off" spellcheck="false" .value=${otherFilter}
            @input=${(event: Event) => {
              otherFilter = (event.target as HTMLInputElement).value;
              paint();
            }} />
          ${[...byProvider.values()].map(
            (entries) => html`
              <div class="settings-group">
                <div class="settings-group__name">${entries[0].provider.name}</div>
                ${entries.map((entry) => renderMethodRow(entry, false))}
              </div>
            `,
          )}
        </details>
      `;
    }

    function renderConnected(providers: ModelProviderSummary[]): TemplateResult {
      if (providers.length === 0) {
        return html`<div class="settings-muted">No provider is connected yet.</div>`;
      }
      return html`${providers.map(
        (provider) => html`
          <div class="settings-row">
            <div class="settings-row__copy">
              <div>${provider.name}</div>
              <div class="settings-muted">${provider.credentials.map(credentialText).join(", ")}</div>
            </div>
            <button type="button" class="btn" @click=${() => void settings.disconnect(provider.id)}>Disconnect</button>
          </div>
        `,
      )}`;
    }

    /// One model choice: the reasoning model's, or the approvals reviewer's.
    function renderChoice(title: string, choice: ModelChoice, hint?: string): TemplateResult {
      const providers = settings.choosableProviders;
      return html`
        <section class="settings-section">
          <div class="settings-section__title">${title}</div>
          ${hint ? html`<div class="settings-muted">${hint}</div>` : nothing}
          <label class="field">
            <span>Provider</span>
            <select ?disabled=${choice.saving} @change=${(event: Event) =>
              void choice.chooseProvider((event.target as HTMLSelectElement).value)}>
              ${providers.map(
                (provider) => html`<option value=${provider.id} ?selected=${provider.id === choice.provider}>
                  ${provider.name}${provider.credentials.length > 0 || provider.usesCommand ? " (connected)" : ""}
                </option>`,
              )}
            </select>
          </label>
          <label class="field">
            <span>Model</span>
            <select ?disabled=${choice.saving || choice.models.length === 0}
              @change=${(event: Event) => choice.chooseModel((event.target as HTMLSelectElement).value)}>
              ${choice.models.map(
                (model) => html`<option value=${model.id} ?selected=${model.id === choice.model}>
                  ${model.displayName}
                </option>`,
              )}
            </select>
          </label>
          ${choice.modelsError
            ? html`<div class="settings-muted" role="status">${choice.modelsError}</div>`
            : nothing}
          ${choice.error ? html`<div class="settings-muted" role="alert">${choice.error}</div>` : nothing}
          <div class="exec-approval-actions">
            <button type="button" class="btn primary"
              ?disabled=${!choice.unsaved || choice.saving || choice.model === null}
              @click=${() => void choice.save()}>Use this model</button>
          </div>
        </section>
      `;
    }

    /// Voice's provider, model and speaker voice.
    function renderVoice(choice: VoiceChoice): TemplateResult {
      const catalog = choice.catalog;
      const models = catalog?.models ?? [];
      const voices = choice.voices;
      return html`
        <section class="settings-section">
          <div class="settings-section__title">Voice</div>
          <label class="field">
            <span>Provider</span>
            <select ?disabled=${choice.saving} @change=${(event: Event) =>
              choice.chooseProvider((event.target as HTMLSelectElement).value)}>
              ${choice.choosableProviders.map(
                (provider) => html`<option value=${provider.id} ?selected=${provider.id === choice.provider}>
                  ${provider.name}${provider.credentials.length > 0 || provider.usesCommand ? " (connected)" : ""}
                </option>`,
              )}
              ${choice.choosableProviders.some((provider) => provider.id === choice.provider)
                ? nothing
                // A provider the settings name stays visible as itself.
                : html`<option value=${choice.provider} selected>${choice.provider}</option>`}
            </select>
          </label>
          <label class="field">
            <span>Model</span>
            <select ?disabled=${choice.saving || catalog === null} @change=${(event: Event) =>
              choice.chooseModel((event.target as HTMLSelectElement).value || null)}>
              <option value="" ?selected=${choice.model === null}>
                ${catalog ? `Default (${catalog.defaultModel})` : "Provider default"}
              </option>
              ${[...models, ...(choice.model && !models.includes(choice.model) ? [choice.model] : [])].map(
                (model) => html`<option value=${model} ?selected=${model === choice.model}>${model}</option>`,
              )}
            </select>
          </label>
          <label class="field">
            <span>Speaker voice</span>
            <select ?disabled=${choice.saving || voices.length === 0} @change=${(event: Event) =>
              choice.chooseVoice((event.target as HTMLSelectElement).value || null)}>
              <option value="" ?selected=${choice.voice === null}>Provider default</option>
              ${[...voices, ...(choice.voice && !voices.includes(choice.voice) ? [choice.voice] : [])].map(
                (voice) => html`<option value=${voice} ?selected=${voice === choice.voice}>${voice}</option>`,
              )}
            </select>
          </label>
          ${choice.error ? html`<div class="settings-muted" role="alert">${choice.error}</div>` : nothing}
          <div class="exec-approval-actions">
            <button type="button" class="btn primary" ?disabled=${!choice.unsaved || choice.saving}
              @click=${() => void choice.save()}>Use this voice</button>
          </div>
          ${renderScreenContext(choice)}
        </section>
      `;
    }

    /// The screen context switch, which the whole row toggles.
    function renderScreenContext(choice: VoiceChoice): TemplateResult {
      return html`
        <label class="settings-row settings-row--toggle">
          <div class="settings-row__copy">
            <div>Show JT your screens</div>
            <div class="settings-muted">
              With each thing you say, JT sees every display until it answers. Screenshots are never saved.
              OpenAI voice only for now.
            </div>
          </div>
          <input type="checkbox" role="switch" .checked=${live(choice.screenContext)} ?disabled=${choice.saving}
            @change=${(event: Event) => void choice.setScreenContext((event.target as HTMLInputElement).checked)} />
        </label>
      `;
    }

    function content(): TemplateResult {
      if (settings.loading) {
        return html`<div class="settings-muted" role="status">Loading…</div>`;
      }
      const { featured, others } = settings.methods;
      return html`
        <div class="settings">
          <div class="exec-approval-header">
            <div class="exec-approval-title">Models</div>
          </div>
          ${settings.error ? html`<div class="exec-approval-error" role="alert">${settings.error}</div>` : nothing}
          ${renderChoice("Reasoning model", settings.reasoning)}
          ${renderVoice(settings.voice)}
          ${renderChoice("Approvals reviewer", settings.reviewer,
            "Reviews commands in Workspace conversations before you are asked.")}
          <section class="settings-section">
            <div class="settings-section__title">Connected</div>
            ${renderConnected(settings.connected)}
          </section>
          <section class="settings-section">
            <div class="settings-section__title">Connect a provider</div>
            ${settings.connecting ? renderConnectForm(settings.connecting) : nothing}
            ${featured.map((entry) => renderMethodRow(entry, true))}
            ${others.length > 0 ? renderOthers(others) : nothing}
          </section>
          <div class="exec-approval-actions">
            <button type="button" class="btn"
              ?disabled=${settings.saving || (settings.connecting !== null && settings.connecting.phase !== "form")}
              @click=${close}>Done</button>
          </div>
        </div>
      `;
    }

    function paint() {
      render(() =>
        renderModalDialog({
          label: "Models",
          description: "Choose the reasoning model and voice, and connect providers",
          onCancel: close,
          className: "jt-modal--settings",
          content: content(),
        }),
      );
    }

    paint();
    void settings.load();
  });
}

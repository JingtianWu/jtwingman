// The Usage dialog: what JT's model calls and tool calls came to over the last 7, 30 or 90 days,
// in the insights report's order: overview, cost, models, sources, top tools, activity and
// notable runs.
import { html, nothing, type TemplateResult } from "lit";
import { styleMap } from "lit/directives/style-map.js";
import type { Client } from "../client";
import { icons } from "../lib/icons.ts";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import type { UsageModel } from "../protocol/v2/UsageModel";
import type { UsageNotableKind } from "../protocol/v2/UsageNotableKind";
import type { UsageOverview } from "../protocol/v2/UsageOverview";
import type { UsageReportParams } from "../protocol/v2/UsageReportParams";
import type { UsageReportResponse } from "../protocol/v2/UsageReportResponse";
import type { UsageSource } from "../protocol/v2/UsageSource";
import "../styles/usage.css";

export type UsageDialogOptions = {
  client: Pick<Client, "request">;
};

const PERIODS = [7, 30, 90] as const;
const DEFAULT_DAYS = 30;
const TOP_TOOLS = 15;
const PEAK_HOURS = 5;

const SOURCE_WORDS: Record<UsageSource, string> = {
  conversation: "Conversations",
  voice: "Voice",
  task: "Background tasks",
  scheduledRun: "Scheduled runs",
};

const NOTABLE_WORDS: Record<UsageNotableKind, string> = {
  longestRun: "Longest run",
  mostTokens: "Most tokens",
  mostToolCalls: "Most tool calls",
};

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const count = (value: number) => value.toLocaleString("en-US");

const day = (seconds: number, withYear: boolean) =>
  new Date(seconds * 1000).toLocaleDateString("en-US", {
    month: "short", day: "2-digit", ...(withYear ? { year: "numeric" } : {}),
  });

const hour12 = (hour: number) => `${hour % 12 || 12}${hour < 12 ? "AM" : "PM"}`;

const runs = (value: number) => `${count(value)} run${value === 1 ? "" : "s"}`;

/// Known costs survive later included, subscription or unpriced calls; the status describes only the
/// latest call.
function modelCost(model: UsageModel): string {
  if (model.costNanos > 0) return model.costLabel;
  switch (model.costStatus) {
    case "estimated":
      return model.costLabel;
    case "included":
      return "Included";
    case "subscription":
      return "Subscription, not billed per token";
    case "unknown":
      return "Unknown";
  }
}

let usageOpen = false;

/// Opens the Usage dialog; one at a time.
export function showUsageDialog(options: UsageDialogOptions): Promise<void> {
  if (usageOpen) return Promise.resolve();
  usageOpen = true;
  return withPromiseModalHost<void>(undefined, (modal) => {
    const { finish, render } = modal;
    let days: number = DEFAULT_DAYS;
    let report: UsageReportResponse | null = null;
    let loading = false;
    let error: string | null = null;
    // Only the latest request's answer is shown, so a slower earlier period never replaces it.
    let latest = 0;
    modal.onClosed = () => {
      usageOpen = false;
    };

    async function load() {
      const asked = ++latest;
      loading = true;
      error = null;
      if (report?.days !== days) report = null;
      paint();
      try {
        const params: UsageReportParams = { days };
        const answer = await options.client.request<UsageReportResponse>("usage/report", params);
        if (asked !== latest) return;
        report = answer;
      } catch (failure) {
        if (asked !== latest) return;
        error = failure instanceof Error ? failure.message : String(failure);
      }
      loading = false;
      paint();
    }

    function choose(period: number) {
      if (period === days && report?.days === period) return;
      days = period;
      void load();
    }

    function renderControls(): TemplateResult {
      return html`
        <div class="usage-controls" role="group" aria-label="Period">
          ${PERIODS.map(
            (period) => html`<button type="button" class=${period === days ? "btn btn--xs primary" : "btn btn--xs"}
              aria-pressed=${period === days ? "true" : "false"} @click=${() => choose(period)}>${period}d</button>`,
          )}
          <button type="button" class="btn btn--xs" aria-label="Refresh" title="Refresh" ?disabled=${loading}
            @click=${() => void load()}>${icons.refresh}</button>
        </div>
      `;
    }

    function stat(label: string, value: string): TemplateResult {
      return html`<div class="usage-stat"><dt>${label}</dt><dd>${value}</dd></div>`;
    }

    function renderOverview(overview: UsageOverview): TemplateResult {
      return html`
        <section class="settings-section" aria-label="Overview">
          <div class="settings-section__title">Overview</div>
          <dl class="usage-stats">
            ${stat("Runs", count(overview.runs))}
            ${stat("API calls", count(overview.apiCalls))}
            ${stat("Tool calls", count(overview.toolCalls))}
            ${stat("Input tokens", count(overview.tokens.input))}
            ${stat("Output tokens", count(overview.tokens.output))}
            ${stat("Cache read", count(overview.tokens.cacheRead))}
            ${stat("Cache write", count(overview.tokens.cacheWrite))}
            ${stat("Total tokens", count(overview.tokens.total))}
            ${overview.activeSeconds > 0
              ? html`${stat("Active time", `~${overview.activeTimeLabel}`)}
                  ${stat("Average run", `~${overview.averageRunLabel}`)}`
              : nothing}
            ${stat("Tokens per run", count(Math.round(overview.averageTokensPerRun)))}
          </dl>
        </section>
      `;
    }

    /// The cost buckets, each only when it has something; included, subscription and unknown runs
    /// are counted, never added to the estimate as $0.
    function renderCost(overview: UsageOverview): TemplateResult | typeof nothing {
      const lines: TemplateResult[] = [];
      if (overview.estimatedCostNanos > 0) {
        lines.push(stat("Estimated", overview.estimatedCostLabel));
      }
      if (overview.includedCostRuns > 0) {
        lines.push(stat("Included", `${runs(overview.includedCostRuns)} (subscription, no provider invoice)`));
      }
      if (overview.subscriptionCostRuns > 0) {
        lines.push(stat("Subscription", `${runs(overview.subscriptionCostRuns)}, not billed per token`));
      }
      if (overview.unknownCostRuns > 0) {
        lines.push(stat("Unknown", `${runs(overview.unknownCostRuns)} (no pricing data)`));
      }
      if (overview.modelsWithoutPricing.length > 0) {
        lines.push(stat("No price for", overview.modelsWithoutPricing.join(", ")));
      }
      if (lines.length === 0) return nothing;
      return html`
        <section class="settings-section" aria-label="Cost">
          <div class="settings-section__title">Cost</div>
          <dl class="usage-stats usage-stats--wide">${lines}</dl>
        </section>
      `;
    }

    function table(
      label: string, head: string[], rows: TemplateResult[], after: TemplateResult | typeof nothing = nothing,
    ): TemplateResult | typeof nothing {
      if (rows.length === 0) return nothing;
      return html`
        <section class="settings-section" aria-label=${label}>
          <div class="settings-section__title">${label}</div>
          <table class="usage-table">
            <thead><tr>${head.map((cell) => html`<th scope="col">${cell}</th>`)}</tr></thead>
            <tbody>${rows}</tbody>
          </table>
          ${after}
        </section>
      `;
    }

    function renderModels(shown: UsageReportResponse): TemplateResult | typeof nothing {
      return table("Models", ["Model", "Runs", "Tokens", "Cost"], shown.models.map(
        (model) => html`<tr>
          <td class="usage-name">${model.model}</td>
          <td>${count(model.runs)}</td>
          <td>${count(model.tokens.total)}</td>
          <td>${modelCost(model)}</td>
        </tr>`,
      ));
    }

    /// Shown when there is more than one source, or the only one is not typed conversations.
    function renderSources(shown: UsageReportResponse): TemplateResult | typeof nothing {
      const sources = shown.sources;
      if (sources.length === 0 || (sources.length === 1 && sources[0].source === "conversation")) return nothing;
      return table("Sources", ["Source", "Runs", "API calls", "Tokens"], sources.map(
        (source) => html`<tr>
          <td class="usage-name">${SOURCE_WORDS[source.source]}</td>
          <td>${count(source.runs)}</td>
          <td>${count(source.apiCalls)}</td>
          <td>${count(source.tokens.total)}</td>
        </tr>`,
      ));
    }

    function renderTools(shown: UsageReportResponse): TemplateResult | typeof nothing {
      const more = shown.tools.length - TOP_TOOLS;
      return table(
        "Top tools",
        ["Tool", "Calls", "%"],
        shown.tools.slice(0, TOP_TOOLS).map(
          (tool) => html`<tr>
            <td class="usage-name">${tool.name}</td>
            <td>${count(tool.count)}</td>
            <td>${tool.percentage.toFixed(1)}%</td>
          </tr>`,
        ),
        more > 0 ? html`<div class="settings-muted">… and ${more} more tools</div>` : nothing,
      );
    }

    function renderActivity(shown: UsageReportResponse): TemplateResult | typeof nothing {
      const activity = shown.activity;
      if (!activity) return nothing;
      const peak = Math.max(...activity.byWeekday, 0);
      const peakHours = activity.byHour
        .map((runsInHour, hour) => ({ hour, runs: runsInHour }))
        .filter((entry) => entry.runs > 0)
        .sort((a, b) => b.runs - a.runs)
        .slice(0, PEAK_HOURS);
      return html`
        <section class="settings-section" aria-label="Activity">
          <div class="settings-section__title">Activity</div>
          <div class="usage-weekdays">
            ${activity.byWeekday.map(
              (value, index) => html`<div class="usage-weekday">
                <span>${WEEKDAYS[index]}</span>
                <span class="usage-bar"><span style=${styleMap({ width: `${peak > 0 ? (value / peak) * 100 : 0}%` })}></span></span>
                <span>${count(value)}</span>
              </div>`,
            )}
          </div>
          <dl class="usage-stats usage-stats--wide">
            ${peakHours.length > 0
              ? stat("Peak hours", peakHours.map((entry) => `${hour12(entry.hour)} (${entry.runs})`).join(", "))
              : nothing}
            ${activity.activeDays > 0 ? stat("Active days", count(activity.activeDays)) : nothing}
            ${activity.bestStreak > 1 ? stat("Best streak", `${activity.bestStreak} consecutive days`) : nothing}
          </dl>
        </section>
      `;
    }

    function renderNotable(shown: UsageReportResponse): TemplateResult | typeof nothing {
      if (shown.notable.length === 0) return nothing;
      return html`
        <section class="settings-section" aria-label="Notable runs">
          <div class="settings-section__title">Notable runs</div>
          <dl class="usage-stats usage-stats--wide">
            ${shown.notable.map((notable) => stat(
              NOTABLE_WORDS[notable.kind],
              `${notable.valueLabel} (${day(notable.startedAt, false)}, ${notable.run.name ?? notable.run.id})`,
            ))}
          </dl>
        </section>
      `;
    }

    function renderReport(shown: UsageReportResponse): TemplateResult {
      const overview = shown.overview;
      if (!overview) {
        return html`<div class="settings-muted" role="status">No usage in the last ${shown.days} days.</div>`;
      }
      return html`
        <div class="settings-muted">
          ${day(overview.firstUsedAt, true)} – ${day(overview.lastUsedAt, true)}
        </div>
        <div class="settings-muted">
          These are JT's own counts and estimates at list prices; your provider's bill is the record.
        </div>
        ${renderOverview(overview)}
        ${renderCost(overview)}
        ${renderModels(shown)}
        ${renderSources(shown)}
        ${renderTools(shown)}
        ${renderActivity(shown)}
        ${renderNotable(shown)}
      `;
    }

    function content(): TemplateResult {
      return html`
        <div class="settings">
          <div class="exec-approval-header">
            <div>
              <div class="exec-approval-title">Usage</div>
              <div class="settings-muted">Last ${days} days</div>
            </div>
            ${renderControls()}
          </div>
          ${error ? html`<div class="exec-approval-error" role="alert">${error}</div>` : nothing}
          ${loading && !report ? html`<div class="settings-muted" role="status">Loading…</div>` : nothing}
          ${report ? renderReport(report) : nothing}
          <div class="exec-approval-actions">
            <button type="button" class="btn" @click=${() => finish()}>Done</button>
          </div>
        </div>
      `;
    }

    function paint() {
      render(() =>
        renderModalDialog({
          label: "Usage",
          description: "What JT's models and tools used over the last days, with estimated costs",
          onCancel: () => finish(),
          className: "jt-modal--usage",
          content: content(),
        }),
      );
    }

    void load();
  });
}

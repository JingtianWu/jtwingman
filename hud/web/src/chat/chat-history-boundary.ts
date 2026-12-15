// In-flow "earlier history" boundary rendered above the transcript.
import { html, type TemplateResult } from "lit";

export type ChatHistoryBoundaryProps = {
  hasMore: boolean;
  loading: boolean;
  onShowEarlier: () => void;
};

export function renderChatHistoryBoundary(props: ChatHistoryBoundaryProps): TemplateResult {
  const label = props.loading ? "Loading earlier messages…" : "Show earlier";
  return html`
    <div class="chat-history-boundary ${props.loading ? "chat-history-boundary--loading" : ""}">
      <span class="chat-history-boundary__line" aria-hidden="true"></span>
      <button
        class="chat-history-boundary__action"
        type="button"
        ?disabled=${props.loading}
        aria-busy=${props.loading ? "true" : "false"}
        aria-label=${label}
        @click=${props.onShowEarlier}
      >
        <span role="status">${label}</span>
      </button>
      <span class="chat-history-boundary__line" aria-hidden="true"></span>
    </div>
  `;
}

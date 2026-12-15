import { html, LitElement, nothing, type TemplateResult } from "lit";
import { customElement, state } from "lit/decorators.js";
import { icons } from "./icons.ts";
import { activeModalLayer } from "./modal-layers.ts";

type ToastDismissReason = "action" | "dismiss" | "disconnected" | "replaced" | "timeout";

export type ToastOptions = {
  message: string | TemplateResult;
  placement?: "top" | "bottom";
  icon?: TemplateResult;
  actionLabel?: string;
  onAction?: () => void;
  onDismiss?: (reason: ToastDismissReason) => void;
  durationMs?: number;
  /** Wait behind the active toast instead of replacing it. */
  fifo?: boolean;
};

const DEFAULT_TOAST_DURATION_MS = 6_000;

// Outcomes reported before the host exists are held, not dropped.
let queuedToast: ToastOptions | null = null;

@customElement("jt-toast-host")
class JtToastHost extends LitElement {
  @state() private toast: ToastOptions | null = null;
  @state() private active = false;
  private readonly toastQueue: ToastOptions[] = [];
  private dismissTimer: ReturnType<typeof globalThis.setTimeout> | null = null;
  private remainingMs = 0;
  private deadline = 0;
  private hovered = false;

  createRenderRoot() {
    return this;
  }

  override connectedCallback() {
    super.connectedCallback();
    this.hovered = this.querySelector(".app-toast")?.matches(":hover") ?? false;
    this.syncDismissTimer();
    const pending = queuedToast;
    queuedToast = null;
    if (pending) {
      this.show(pending);
    }
  }

  override disconnectedCallback() {
    super.disconnectedCallback();
    // append() relocations reconnect before reactions run. Keep the notification
    // and its deadline; only a real removal dismisses or returns it from a modal.
    if (this.isConnected) {
      return;
    }
    if (this.parentElement?.localName === "dialog") {
      (activeModalLayer() ?? document.body).append(this);
    } else {
      this.dismiss("disconnected");
    }
  }

  show(options: ToastOptions) {
    if (options.fifo && this.toast) {
      this.toastQueue.push(options);
      return;
    }
    this.finishDismiss("replaced");
    this.toast = options;
    this.active = true;
    this.remainingMs = options.durationMs ?? DEFAULT_TOAST_DURATION_MS;
    this.syncDismissTimer();
  }

  override updated() {
    // Lit can retain a focused child on replacement, or remove the action that
    // held focus. Reconcile after rendering rather than inheriting stale focus.
    if (!this.toast) {
      this.hovered = false;
    }
    this.syncDismissTimer();
  }

  private syncDismissTimer(focused?: boolean) {
    if (!this.toast || !this.active || !this.isConnected) {
      return;
    }
    const hasFocus = focused ?? this.contains(this.ownerDocument.activeElement);
    if (this.hovered || hasFocus) {
      if (this.dismissTimer !== null) {
        this.remainingMs = Math.max(0, this.deadline - performance.now());
        globalThis.clearTimeout(this.dismissTimer);
        this.dismissTimer = null;
      }
    } else if (this.dismissTimer === null) {
      this.deadline = performance.now() + this.remainingMs;
      this.dismissTimer = globalThis.setTimeout(() => this.dismiss("timeout"), this.remainingMs);
    }
  }

  private clearDismissTimer() {
    if (this.dismissTimer !== null) {
      globalThis.clearTimeout(this.dismissTimer);
      this.dismissTimer = null;
    }
  }

  private finishDismiss(reason: ToastDismissReason) {
    const toast = this.toast;
    this.clearDismissTimer();
    this.active = false;
    this.toast = null;
    toast?.onDismiss?.(reason);
    if (reason === "disconnected") {
      this.hovered = false;
      const queued = this.toastQueue.splice(0);
      for (const pending of queued) {
        pending.onDismiss?.("disconnected");
      }
    } else if (reason !== "replaced") {
      const next = this.toastQueue.shift();
      if (next) {
        this.show(next);
      }
    }
  }

  private dismiss(reason: ToastDismissReason) {
    if (!this.toast) {
      return;
    }
    this.finishDismiss(reason);
  }

  override render() {
    const toast = this.toast;
    if (!toast) {
      return nothing;
    }
    return html`
      <div
        class="app-toast ${toast.placement === "bottom" ? "app-toast--bottom" : ""}"
        data-active=${this.active ? "true" : "false"}
        role="status"
        aria-live="polite"
        aria-atomic="true"
        @pointerenter=${() => {
          this.hovered = true;
          this.syncDismissTimer();
        }}
        @pointerleave=${() => {
          this.hovered = false;
          this.syncDismissTimer();
        }}
        @focusin=${() => this.syncDismissTimer(true)}
        @focusout=${(event: FocusEvent) => {
          // relatedTarget keeps transfers between Undo and Dismiss paused.
          this.syncDismissTimer(
            event.relatedTarget instanceof Node && this.contains(event.relatedTarget),
          );
        }}
      >
        ${
          toast.icon
            ? html`<span class="app-toast__icon" aria-hidden="true">${toast.icon}</span>`
            : nothing
        }
        <span class="app-toast__message">${toast.message}</span>
        ${
          toast.actionLabel && toast.onAction
            ? html`
                <button
                  type="button"
                  class="app-toast__action"
                  @click=${() => {
                    this.dismiss("action");
                    toast.onAction?.();
                  }}
                >
                  ${toast.actionLabel}
                </button>
              `
            : nothing
        }
        <button
          type="button"
          class="app-toast__dismiss"
          aria-label="Dismiss"
          @click=${() => this.dismiss("dismiss")}
        >
          ${icons.x}
        </button>
      </div>
    `;
  }
}

export function showToast(options: ToastOptions): boolean {
  if (typeof document === "undefined") {
    return false;
  }
  const host = document.querySelector<JtToastHost>("jt-toast-host");
  if (!host) {
    queuedToast = options;
    return false;
  }
  const modal = activeModalLayer();
  if (modal && host.parentElement !== modal) {
    modal.append(host);
  }
  host.show(options);
  return true;
}

// Presents Promise-based confirmation without relying on a native dialog bridge.
import { html, nothing } from "lit";
import { renderModalDialog } from "./modal-dialog.ts";
import { withPromiseModalHost } from "./promise-modal-host.ts";

export type ConfirmDialogOptions = {
  title?: string;
  message: string;
  details?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  signal?: AbortSignal;
};

let confirmationActive = false;

function presentConfirmDialog(options: ConfirmDialogOptions): Promise<boolean> {
  return withPromiseModalHost({ signal: options.signal, value: false }, ({ render, finish }) => {
    const title = options.title ?? "Confirm";
    const content = () =>
      renderModalDialog({
        label: title,
        description: options.message,
        onCancel: () => finish(false),
        content: html`
          <div class="exec-approval-card">
            <div class="exec-approval-header">
              <div>
                <div class="exec-approval-title">${title}</div>
                <div class="exec-approval-sub" style="white-space: pre-line">
                  ${options.message}
                </div>
              </div>
            </div>
            ${
              options.details
                ? html`<div class="exec-approval-command mono">${options.details}</div>`
                : nothing
            }
            <div class="exec-approval-actions">
              <button
                type="button"
                class="btn ${options.danger ? "danger" : "primary"}"
                @click=${() => finish(true)}
              >
                ${options.confirmLabel ?? "Confirm"}
              </button>
              <button type="button" class="btn" autofocus @click=${() => finish(false)}>
                ${options.cancelLabel ?? "Cancel"}
              </button>
            </div>
          </div>
        `,
      });
    render(content);
  });
}

/** Native confirms block reentrancy; reject a second request instead of replaying it later. */
export function showConfirmDialog(options: ConfirmDialogOptions): Promise<boolean> {
  if (confirmationActive) {
    return Promise.resolve(false);
  }
  confirmationActive = true;
  return presentConfirmDialog(options).finally(() => {
    confirmationActive = false;
  });
}

// The editor of a pasted text: the user corrects it before sending, and may move it into the text
// field while it is short enough.
import { html } from "lit";
import { renderModalDialog } from "../lib/modal-dialog.ts";
import { withPromiseModalHost } from "../lib/promise-modal-host.ts";
import { canShowInTextField } from "./pasted-text.ts";

export type PastedTextEdit = {
  action: "save" | "show";
  text: string;
  /** The page takes focus again only once the editor has faded out. */
  closed: Promise<void>;
};

export function showPastedTextEditor(options: { name: string; text: string }): Promise<PastedTextEdit | null> {
  let closedResolve = () => {};
  const closed = new Promise<void>((resolve) => {
    closedResolve = resolve;
  });
  return withPromiseModalHost<PastedTextEdit | null>({ value: null }, (modal) => {
    const { host, finish, render } = modal;
    modal.onClosed = closedResolve;
    // Tracked so the actions follow the text across their boundaries only: the value binding is
    // constant, so the field stays uncontrolled and keeps its caret through the repaints.
    let empty = options.text.trim() === "";
    let showable = canShowInTextField(options.text);
    const field = () => host.querySelector<HTMLTextAreaElement>('textarea[name="text"]');

    const handleInput = (event: Event) => {
      const value = (event.target as HTMLTextAreaElement).value;
      const nextEmpty = value.trim() === "";
      const nextShowable = canShowInTextField(value);
      if (nextEmpty !== empty || nextShowable !== showable) {
        empty = nextEmpty;
        showable = nextShowable;
        paint();
      }
    };

    const submit = (action: PastedTextEdit["action"]) => {
      const text = field()?.value;
      if (text === undefined || text.trim() === "" || (action === "show" && !canShowInTextField(text))) {
        return;
      }
      finish({ action, text, closed });
    };

    function paint() {
      render(() =>
        renderModalDialog({
          label: "Edit pasted text",
          description: options.name,
          className: "jt-modal--editor",
          onCancel: () => finish(null),
          content: html`
            <form
              class="exec-approval-card pasted-text-editor"
              @submit=${(event: Event) => {
                event.preventDefault();
                submit("save");
              }}
            >
              <div class="exec-approval-header">
                <div class="exec-approval-title">Edit pasted text</div>
              </div>
              <textarea
                name="text"
                class="pasted-text-editor__field"
                aria-label="Edit pasted text"
                spellcheck="false"
                .value=${options.text}
                @input=${handleInput}
                autofocus
              ></textarea>
              <div class="exec-approval-actions">
                <button type="submit" class="btn primary" ?disabled=${empty}>Save</button>
                <button
                  type="button"
                  class="btn"
                  ?disabled=${empty || !showable}
                  title=${showable ? "" : "Too long to show in the text field"}
                  @click=${() => submit("show")}
                >
                  Save and show in text field
                </button>
                <button type="button" class="btn" @click=${() => finish(null)}>Cancel</button>
              </div>
            </form>
          `,
        }),
      );
    }

    paint();
  });
}

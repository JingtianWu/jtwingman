import { html, type TemplateResult } from "lit";
import "../components/hud-frame.ts";
import "../components/jt-modal.ts";

export function renderModalDialog(params: {
  label: string;
  description: string;
  onCancel: (event: Event) => void;
  content: TemplateResult;
  /** A dialog of another size or dim adds its own class. */
  className?: string;
}) {
  return html`
    <jt-modal>
      <dialog
        class=${params.className ? `jt-modal ${params.className}` : "jt-modal"}
        aria-label=${params.label}
        aria-description=${params.description}
        @cancel=${(event: Event) => {
          event.preventDefault();
          params.onCancel(event);
        }}
        @click=${(event: MouseEvent) => {
          if (event.target === event.currentTarget) {
            params.onCancel(event);
          }
        }}
      >
        <hud-frame></hud-frame>
        <div class="jt-modal__body">${params.content}</div>
      </dialog>
    </jt-modal>
  `;
}

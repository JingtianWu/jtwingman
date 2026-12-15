import { PRESENTATION_CHANGED } from "../menus/menu-surface.ts";
import { animateWithClass } from "../lib/animate.ts";
import { setModalLayer } from "../lib/modal-layers.ts";
import type { HudPresentation } from "../presentation.ts";

/// Opens the native dialog it holds once it is in the document and fades it in; Escape, a click
/// on the backdrop and the HUD collapsing cancel it.
export class JtModal extends HTMLElement {
  private dialog: HTMLDialogElement | null = null;
  /// The HUD collapsed: the dialog is out of sight, and a hidden page may hold its fade.
  private collapsed = false;

  connectedCallback(): void {
    const dialog = this.querySelector("dialog");
    if (!dialog) {
      return;
    }
    this.dialog = dialog;
    if (!dialog.open) {
      dialog.showModal();
    }
    document.addEventListener(PRESENTATION_CHANGED, this.onPresentation);
    // In the next frame, once the dialog's content has drawn: its [autofocus] element, or else the
    // dialog itself. Left to showModal(), focus can land in a frame that keeps every key, as a PDF's does.
    requestAnimationFrame(() => {
      const elementToFocus = dialog.querySelector<HTMLElement>("[autofocus]");
      if (elementToFocus && typeof elementToFocus.focus === "function") {
        elementToFocus.focus();
      } else {
        dialog.focus();
      }
    });
    void animateWithClass(dialog, "show");
    setModalLayer(dialog, true);
  }

  /// Fades the dialog out; it no longer counts as open from the start of the fade.
  hide(): Promise<void> {
    const dialog = this.dialog!;
    const hidden = this.collapsed ? Promise.resolve() : animateWithClass(dialog, "hide");
    setModalLayer(dialog, false);
    return hidden;
  }

  disconnectedCallback(): void {
    document.removeEventListener(PRESENTATION_CHANGED, this.onPresentation);
    const dialog = this.dialog;
    this.dialog = null;
    if (!dialog) {
      return;
    }
    setModalLayer(dialog, false);
    if (dialog.open) {
      dialog.close();
    }
  }

  private onPresentation = (event: Event): void => {
    const reopened = this.collapsed;
    this.collapsed = !(event as CustomEvent<HudPresentation>).detail.panelsOpen;
    const dialog = this.dialog!;
    if (this.collapsed) {
      dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    }
    // A pending submission can refuse cancellation. Suspend its dim while hidden and fade it in
    // again when the HUD reopens; a dialog already fading out must stay dismissed.
    const layered = !this.collapsed && dialog.open && !dialog.classList.contains("hide");
    if (layered && reopened) {
      void animateWithClass(dialog, "show");
    }
    setModalLayer(dialog, layered);
  };
}

if (!customElements.get("jt-modal")) {
  customElements.define("jt-modal", JtModal);
}

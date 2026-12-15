import { html, svg } from "lit";
import { COLLAPSE_HUD } from "../presentation.ts";

const chevrons = {
  left: svg`<path d="m15 5-7 7 7 7" />`,
  right: svg`<path d="m9 5 7 7-7 7" />`,
};

/// The arrow on a panel's inner edge; it points back to the screen edge and collapses the HUD.
export function renderCollapseArrow(side: "left" | "right") {
  return html`<button
    type="button"
    class="collapse-arrow"
    tabindex="-1"
    aria-label="Collapse"
    @click=${(event: Event) =>
      (event.currentTarget as HTMLElement).dispatchEvent(new CustomEvent(COLLAPSE_HUD, { bubbles: true }))}
  >
    <svg viewBox="0 0 24 24" aria-hidden="true">${chevrons[side]}</svg>
  </button>`;
}

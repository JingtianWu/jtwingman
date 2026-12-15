import {
  announceMenu,
  focusMenuOnOpen,
  onMenuDismiss,
} from "../menus/menu-surface";
import { computePosition, flip, shift, size } from "@floating-ui/dom";
import { html, LitElement, nothing, type TemplateResult } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";

export type MenuItem =
  | {
      kind: "item";
      id: string;
      label: string;
      /// A line under the label saying what the choice does.
      description?: string;
      icon?: TemplateResult;
      checked?: boolean;
      danger?: boolean;
      disabled?: boolean;
    }
  | { kind: "separator" }
  | { kind: "title"; label: string };

/// A small menu at a point, below it or above it, placed from its measured size: it flips to
/// the other side when there is no room, stays inside the window and scrolls when taller than
/// the room left. It closes on a choice, a click outside, or Escape; arrows move.
@customElement("jt-menu")
export class JtMenu extends LitElement {
  private menuListeners?: AbortController;
  @property({ attribute: false }) items: MenuItem[] = [];
  @property({ attribute: false }) anchor: { x: number; y: number } = { x: 0, y: 0 };
  @property({ attribute: false }) placement: "bottom-start" | "top-start" = "bottom-start";
  @property({ attribute: false }) label = "";
  @property({ attribute: false }) onSelect: (id: string) => void = () => {};
  @property({ attribute: false }) onClose: () => void = () => {};

  createRenderRoot() {
    return this;
  }

  connectedCallback(): void {
    super.connectedCallback();
    announceMenu();
    this.menuListeners = new AbortController();
    onMenuDismiss(() => this.onClose(), this.menuListeners.signal);
    window.setTimeout(() => {
      if (!this.isConnected) return;
      document.addEventListener("pointerdown", this.onPointerDown, true);
      document.addEventListener("keydown", this.onKeyDown, true);
      const menu = this.querySelector<HTMLElement>("[role=menu]");
      if (menu) focusMenuOnOpen(menu, [...this.querySelectorAll<HTMLElement>("[role=menuitem]")]);
    });
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.menuListeners?.abort();
    document.removeEventListener("pointerdown", this.onPointerDown, true);
    document.removeEventListener("keydown", this.onKeyDown, true);
  }

  private onPointerDown = (event: PointerEvent): void => {
    if (!this.contains(event.target as Node)) {
      this.onClose();
    }
  };

  private onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      this.onClose();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
      return;
    }
    event.preventDefault();
    const buttons = [...this.querySelectorAll<HTMLElement>("[role=menuitem]:not(:disabled)")];
    const index = buttons.indexOf(document.activeElement as HTMLElement);
    if (index < 0) {
      buttons[event.key === "ArrowDown" ? 0 : buttons.length - 1]?.focus();
      return;
    }
    const next = event.key === "ArrowDown" ? index + 1 : index - 1;
    buttons[(next + buttons.length) % buttons.length]?.focus();
  };

  override updated(): void {
    const menu = this.querySelector<HTMLElement>("[role=menu]")!;
    const { x, y } = this.anchor;
    const point = { getBoundingClientRect: () => new DOMRect(x, y, 0, 0) };
    void computePosition(point, menu, {
      placement: this.placement,
      strategy: "fixed",
      middleware: [
        flip({ fallbackStrategy: "bestFit" }),
        shift({ padding: 10 }),
        size({
          padding: 10,
          apply: ({ availableHeight }) => {
            menu.style.setProperty("--auto-size-available-height", `${availableHeight}px`);
          },
        }),
      ],
    }).then((position) => {
      menu.style.left = `${position.x}px`;
      menu.style.top = `${position.y}px`;
    });
  }

  render() {
    return html`
      <div class="jt-menu" role="menu" tabindex="-1" aria-label=${this.label}>
        ${repeat(
          this.items,
          (item, index) => (item.kind === "item" ? item.id : `${item.kind}-${index}`),
          (item) => {
            if (item.kind === "separator") {
              return html`<div class="jt-menu__separator" role="separator"></div>`;
            }
            if (item.kind === "title") {
              return html`<div class="jt-menu__title">${item.label}</div>`;
            }
            return html`
              <button
                type="button"
                role="menuitem"
                class="jt-menu__item${item.danger ? " jt-menu__item--danger" : ""}"
                ?disabled=${item.disabled ?? false}
                aria-checked=${item.checked === undefined ? nothing : String(item.checked)}
                @click=${() => {
                  this.onClose();
                  this.onSelect(item.id);
                }}
              >
                <span class="jt-menu__icon" aria-hidden="true">${item.icon ?? nothing}</span>
                <span class="jt-menu__text">${item.label}${item.description
                  ? html`<span class="chat-controls__permission-option-description">${item.description}</span>`
                  : nothing}</span>
                ${item.checked ? html`<span class="jt-menu__check" aria-hidden="true">✓</span>` : nothing}
              </button>
            `;
          },
        )}
      </div>
    `;
  }
}

/// The outline a panel draws: every corner cut, or the Daily Context card's step at its top right.
export type FrameShape = "panel" | "context";

/// Half a pixel in, so a one-pixel line falls on whole pixels.
const EDGE = 0.5;
/// How much of each corner is cut.
const CUT = 16;

/// The outline of a box `width` by `height`, as an SVG path.
export function framePath(shape: FrameShape, width: number, height: number): string {
  const right = width - EDGE;
  const bottom = height - EDGE;
  const lowerEdge = `V${height - CUT}L${width - CUT} ${bottom}H${CUT}L${EDGE} ${height - CUT}V${CUT}Z`;
  if (shape === "panel") {
    return `M${CUT} ${EDGE}H${width - CUT}L${right} ${CUT}${lowerEdge}`;
  }
  // The upper part is 44 points narrower; the step meets the full width 104 points down.
  const step = 104;
  return `M${CUT} ${EDGE}H${width - 58}L${width - 44} 14V${step}L${width - 30} ${step + 14}` +
    `H${width - CUT}L${right} ${step + 30}${lowerEdge}`;
}

let nextGradient = 0;

/// A panel's surface: near-black with a gold sheen from its top left, a gold outline and its soft
/// glow. It fills the positioned element it is in. Only its shape takes the pointer, so a click on
/// a cut corner or between two panels reaches the app beneath.
export class HudFrame extends HTMLElement {
  private readonly gradient = `hud-frame-sheen-${nextGradient++}`;
  private observer: ResizeObserver | null = null;

  connectedCallback(): void {
    this.setAttribute("aria-hidden", "true");
    this.draw();
    this.observer = new ResizeObserver(() => this.draw());
    this.observer.observe(this);
  }

  disconnectedCallback(): void {
    this.observer?.disconnect();
    this.observer = null;
  }

  private draw(): void {
    const width = this.offsetWidth;
    const height = this.offsetHeight;
    if (!width || !height) return;
    const path = framePath(this.getAttribute("shape") === "context" ? "context" : "panel", width, height);
    // The outline has a drawing of its own: WebKit applies a glow to a whole drawing, never to one
    // path in it.
    this.innerHTML = `
      <svg class="hud-frame__surface">
        <defs><linearGradient id="${this.gradient}" x1="0" y1="0" x2="1" y2="1">
          <stop class="hud-frame__sheen-start" offset="0"/>
          <stop class="hud-frame__sheen-middle" offset=".5"/>
          <stop class="hud-frame__sheen-end" offset="1"/>
        </linearGradient></defs>
        <path class="hud-frame__fill" d="${path}"/>
        <path class="hud-frame__sheen" fill="url(#${this.gradient})" d="${path}"/>
      </svg>
      <svg class="hud-frame__outline"><path d="${path}"/></svg>`;
  }
}

if (!customElements.get("hud-frame")) {
  customElements.define("hud-frame", HudFrame);
}

import { afterEach, beforeEach, expect, it } from "vitest";
import "./jt-menu";
import type { JtMenu, MenuItem } from "./jt-menu";

const items: MenuItem[] = [
  { kind: "title", label: "Voice input" },
  { kind: "item", id: "a", label: "Push to Talk" },
  { kind: "separator" },
  { kind: "item", id: "b", label: "Always Listening" },
];

// The test document lays nothing out: the window and the menu get their sizes here.
function viewport(width: number, height: number) {
  Object.defineProperty(document.documentElement, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(document.documentElement, "clientHeight", { configurable: true, value: height });
}

async function openMenu(anchor: { x: number; y: number }, height: number, placement?: "bottom-start" | "top-start") {
  const menu = document.createElement("jt-menu") as JtMenu;
  menu.items = items;
  menu.anchor = anchor;
  if (placement) menu.placement = placement;
  document.body.append(menu);
  await menu.updateComplete;
  const panel = menu.querySelector<HTMLElement>("[role=menu]")!;
  Object.defineProperty(panel, "offsetWidth", { configurable: true, value: 220 });
  Object.defineProperty(panel, "offsetHeight", { configurable: true, value: height });
  menu.requestUpdate();
  await menu.updateComplete;
  await new Promise((resolve) => setTimeout(resolve));
  return panel;
}

beforeEach(() => viewport(1000, 900));

afterEach(() => {
  document.body.replaceChildren();
  Reflect.deleteProperty(document.documentElement, "clientWidth");
  Reflect.deleteProperty(document.documentElement, "clientHeight");
});

it("opens upward with its bottom on the anchor, whatever its height", async () => {
  const short = await openMenu({ x: 12, y: 700 }, 120, "top-start");
  expect(short.style.top).toBe("580px");
  expect(short.style.left).toBe("12px");
  document.body.replaceChildren();
  const tall = await openMenu({ x: 12, y: 700 }, 300, "top-start");
  expect(tall.style.top).toBe("400px");
});

it("flips above the anchor when there is no room below", async () => {
  const panel = await openMenu({ x: 100, y: 850 }, 244);
  expect(panel.style.top).toBe("606px");
});

it("opens leftward when there is no room to the right", async () => {
  const panel = await openMenu({ x: 900, y: 100 }, 200);
  expect(panel.style.left).toBe(`${900 - 220}px`);
});

it("stays inside the window and scrolls when taller than the room left", async () => {
  const shifted = await openMenu({ x: 4, y: 100 }, 200);
  expect(shifted.style.left).toBe("10px");
  document.body.replaceChildren();
  const tall = await openMenu({ x: 100, y: 100 }, 2000);
  expect(tall.style.top).toBe("100px");
  expect(tall.style.getPropertyValue("--auto-size-available-height")).toBe(`${900 - 100 - 10}px`);
});

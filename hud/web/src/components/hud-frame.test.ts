import { expect, it } from "vitest";
import { framePath } from "./hud-frame";

/// The corners of a path, in order.
function corners(path: string): [number, number][] {
  let x = 0;
  let y = 0;
  return [...path.matchAll(/([MLHV])([\d.]+)(?: ([\d.]+))?/g)].map(([, command, a, b]) => {
    if (command === "H") x = Number(a);
    else if (command === "V") y = Number(a);
    else [x, y] = [Number(a), Number(b)];
    return [x, y];
  });
}

it("cuts every corner of a panel and stays inside its box", () => {
  const points = corners(framePath("panel", 440, 300));
  expect(points).toHaveLength(8);
  for (const [x, y] of points) {
    expect(x > 0 && x < 440 && y > 0 && y < 300).toBe(true);
    expect((x < 1 || x > 439) && (y < 1 || y > 299)).toBe(false);
  }
});

it("steps the Daily Context card in at its top right", () => {
  const points = corners(framePath("context", 440, 228));
  const right = (from: number, to: number) => Math.max(...points.filter(([, y]) => y >= from && y <= to).map(([x]) => x));
  expect(right(0, 104)).toBe(396);
  expect(right(134, 228)).toBe(439.5);
});

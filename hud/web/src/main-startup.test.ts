import { afterEach, expect, it, vi } from "vitest";
import type { JtRightPanel } from "./components/jt-right-panel";

afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); });

it("stops startup when the backend reports no working folder", async () => {
  const methods: string[] = [];
  vi.stubGlobal("requestAnimationFrame", () => 0);
  vi.stubGlobal("cancelAnimationFrame", () => {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("webkit", { messageHandlers: {
    hudReady: { postMessage() {} },
    presentation: { postMessage() {} },
    backend: { postMessage(line: string) {
      const { id, method } = JSON.parse(line);
      if (!id) return;
      methods.push(method);
      const result = method === "environment/info" ? { shell: { name: "zsh", path: "/bin/zsh" }, cwd: null } : {};
      queueMicrotask(() => window.hud.receive(JSON.stringify({ id, result })));
    } },
  } });
  await import("./main");
  const right = document.querySelector("jt-right-panel") as JtRightPanel;
  await vi.waitFor(() => expect(right.status).toBe("failed: The backend did not report a usable working folder: null"));
  expect(methods).toEqual(["initialize", "environment/info"]);
});

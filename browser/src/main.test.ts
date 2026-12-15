// Browser tests cover the service entry as JT's backend runs it: environment in, ready line
// out, stopped by closing stdin or by SIGTERM.
import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { getFreePort } from "./browser/test-port.js";

const ENTRY = fileURLToPath(new URL("./main.ts", import.meta.url));
const TOKEN = "browser-service-entry-token";

describe("browser service entry", () => {
  const children: ChildProcess[] = [];
  const homes: string[] = [];

  afterEach(async () => {
    for (const child of children.splice(0)) {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGKILL");
      }
    }
    for (const home of homes.splice(0)) {
      await fs.rm(home, { recursive: true, force: true });
    }
  });

  async function startService(env: Record<string, string>) {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "jt-browser-entry-"));
    homes.push(home);
    await fs.writeFile(
      path.join(home, "config.json"),
      JSON.stringify({ browser: { enabled: true, headless: true } }),
    );
    const port = await getFreePort();
    const child = spawn(process.execPath, ["--import", "tsx", ENTRY], {
      env: {
        PATH: process.env.PATH ?? "",
        HOME: process.env.HOME ?? home,
        JT_BROWSER_HOME: home,
        JT_BROWSER_CONTROL_PORT: String(port),
        ...env,
      },
      stdio: ["pipe", "pipe", "pipe"],
    });
    children.push(child);
    const stderr: string[] = [];
    child.stderr?.on("data", (chunk) => stderr.push(String(chunk)));
    return { child, port, stderr };
  }

  async function readReadyLine(child: ChildProcess): Promise<unknown> {
    const lines = createInterface({ input: child.stdout! });
    for await (const line of lines) {
      lines.close();
      return JSON.parse(line);
    }
    throw new Error("service exited before its ready line");
  }

  it("prints its ready line with the control port and stops when stdin closes", async () => {
    const { child, port } = await startService({ JT_BROWSER_TOKEN: TOKEN });
    await expect(readReadyLine(child)).resolves.toEqual({ ready: true, port });

    const health = await fetch(`http://127.0.0.1:${port}/`, {
      headers: { authorization: `Bearer ${TOKEN}` },
    });
    expect(health.status).toBe(200);

    child.stdin?.end();
    const [code] = await once(child, "exit");
    expect(code).toBe(0);
  }, 60_000);

  it("stops on SIGTERM", async () => {
    const { child } = await startService({ JT_BROWSER_TOKEN: TOKEN });
    await readReadyLine(child);
    child.kill("SIGTERM");
    const [code] = await once(child, "exit");
    expect(code).toBe(0);
  }, 60_000);

  it("exits with an error when the backend's token is missing", async () => {
    const { child, stderr } = await startService({});
    const [code] = await once(child, "exit");
    expect(code).toBe(1);
    expect(stderr.join("")).toContain("JT_BROWSER_TOKEN is not set");
  }, 60_000);
});

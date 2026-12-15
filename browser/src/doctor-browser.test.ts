// Browser tests cover the readiness notes the service logs at start.
import { describe, expect, it, vi } from "vitest";
import { noteChromeMcpBrowserReadiness } from "./doctor-browser.js";

const managedBrowserConfig = {
  browser: { profiles: { jt: { cdpPort: 19800 } } },
} satisfies Parameters<typeof noteChromeMcpBrowserReadiness>[0];

const managedHost = {
  resolveManagedExecutable: () => ({
    kind: "chrome" as const,
    path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  }),
} satisfies NonNullable<Parameters<typeof noteChromeMcpBrowserReadiness>[1]>;

const IMPORT_NOTE = "System browser profile cookie import";

function notes(noteFn: ReturnType<typeof vi.fn>): string[] {
  return noteFn.mock.calls.map(([message]) => String(message));
}

function requireNoteTextContaining(noteFn: ReturnType<typeof vi.fn>, expected: string): string {
  const note = notes(noteFn).find((message) => message.includes(expected));
  if (!note) {
    throw new Error(`expected browser doctor note containing ${expected}`);
  }
  return note;
}

describe("browser doctor readiness", () => {
  it("notes only cookie import when Chrome MCP is not configured", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(managedBrowserConfig, { noteFn, ...managedHost });
    expect(notes(noteFn)).toHaveLength(1);
    const importNote = requireNoteTextContaining(noteFn, IMPORT_NOTE);
    expect(importNote).toContain("enabled");
    expect(importNote).toContain("does not access the macOS Keychain");
  });

  it("reports cookie import as disabled when the setting turns it off", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(
      { browser: { ...managedBrowserConfig.browser, allowSystemProfileImport: false } },
      { noteFn, ...managedHost },
    );
    expect(requireNoteTextContaining(noteFn, IMPORT_NOTE)).toContain("disabled");
  });

  it("warns when managed browser profiles have no local executable", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(managedBrowserConfig, {
      noteFn,
      resolveManagedExecutable: () => null,
    });

    expect(noteFn).toHaveBeenCalledWith(
      [
        "- JT-managed browser profile(s) are configured: jt.",
        "- No Chromium-based browser executable was found on this host for JT-managed launch.",
        "- Install Chrome, Chromium, Brave, Edge, or set browser.executablePath explicitly.",
      ].join("\n"),
      "Browser",
    );
  });

  it("warns when Chrome MCP is configured but Chrome is missing", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(
      { browser: { defaultProfile: "user" } },
      { noteFn, ...managedHost, resolveChromeExecutable: () => null },
    );

    const chromeNote = requireNoteTextContaining(noteFn, "Google Chrome was not found");
    expect(chromeNote).toContain("brave://inspect/#remote-debugging");
    expect(chromeNote).toContain("JT does not bundle Chrome");
  });

  it("warns when detected Chrome is too old for Chrome MCP", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(
      { browser: { profiles: { chromeLive: { driver: "existing-session" } } } },
      {
        noteFn,
        ...managedHost,
        resolveChromeExecutable: () => ({
          path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        }),
        readVersion: () => "Google Chrome 143.0.7499.4",
      },
    );

    const note = requireNoteTextContaining(noteFn, "Chrome MCP existing-session");
    expect(note).toContain("too old");
    expect(note).toContain("Chrome 144+");
  });

  it("reports the detected Chrome version for existing-session profiles", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(
      { browser: { profiles: { chromeLive: { driver: "existing-session" } } } },
      {
        noteFn,
        ...managedHost,
        resolveChromeExecutable: () => ({
          path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        }),
        readVersion: () => "Google Chrome 144.0.7534.0",
      },
    );

    expect(requireNoteTextContaining(noteFn, "Chrome MCP existing-session")).toContain(
      "Detected Chrome Google Chrome 144.0.7534.0",
    );
  });

  it("skips Chrome auto-detection when profiles use explicit userDataDir", async () => {
    const noteFn = vi.fn();
    await noteChromeMcpBrowserReadiness(
      {
        browser: {
          profiles: {
            braveLive: {
              driver: "existing-session",
              userDataDir: "/Users/test/Library/Application Support/BraveSoftware/Brave-Browser",
            },
          },
        },
      },
      {
        noteFn,
        ...managedHost,
        resolveChromeExecutable: () => {
          throw new Error("should not look up Chrome");
        },
      },
    );

    const note = requireNoteTextContaining(noteFn, "explicit Chromium user data directory");
    expect(note).toContain("brave://inspect/#remote-debugging");
  });
});

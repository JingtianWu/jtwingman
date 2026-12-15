// Browser tests cover the service's front: the MCP endpoint, the backend's token, the
// browser-origin guard and the conversation-cleanup route, on a real control server.
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { createTestState, type TestState } from "../test-support.js";
import { closeTrackedBrowserTabsForSessions } from "./browser/session-tab-registry.js";
import { getFreePort } from "./browser/test-port.js";
import { startBrowserControlServerFromConfig, stopBrowserControlServer } from "./server.js";

// Stub browser I/O while keeping MCP, the tool, ownership tracking, and cleanup real.
const browserIo = vi.hoisted(() => ({
  browserOpenTab: vi.fn<typeof import("./browser/client.js").browserOpenTab>(),
  browserCloseTabByRawTargetId:
    vi.fn<typeof import("./browser/client.js").browserCloseTabByRawTargetId>(),
}));

vi.mock("./browser/client.js", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./browser/client.js")>()),
  ...browserIo,
}));

const TOKEN = "browser-service-test-token";

describe("browser service front", () => {
  let state: TestState;
  let baseUrl = "";
  const savedEnv = {
    JT_BROWSER_TOKEN: process.env.JT_BROWSER_TOKEN,
    JT_BROWSER_CONTROL_PORT: process.env.JT_BROWSER_CONTROL_PORT,
  };

  beforeAll(async () => {
    state = await createTestState({ prefix: "jt-browser-mcp-" });
    await state.writeConfig({ browser: { enabled: true, headless: true } });
    const port = await getFreePort();
    process.env.JT_BROWSER_TOKEN = TOKEN;
    process.env.JT_BROWSER_CONTROL_PORT = String(port);
    const started = await startBrowserControlServerFromConfig();
    expect(started?.port).toBe(port);
    baseUrl = `http://127.0.0.1:${port}`;
  });

  afterAll(async () => {
    await stopBrowserControlServer();
    for (const [key, value] of Object.entries(savedEnv)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
    await state.cleanup();
  });

  async function connect(token = TOKEN): Promise<Client> {
    const client = new Client({ name: "jt-backend-test", version: "1.0.0" });
    const transport = new StreamableHTTPClientTransport(new URL(`${baseUrl}/mcp`), {
      requestInit: { headers: { authorization: `Bearer ${token}` } },
    });
    await client.connect(transport);
    return client;
  }

  it("refuses to start without the backend's token", async () => {
    await stopBrowserControlServer();
    delete process.env.JT_BROWSER_TOKEN;
    try {
      await expect(startBrowserControlServerFromConfig()).resolves.toBeNull();
    } finally {
      process.env.JT_BROWSER_TOKEN = TOKEN;
      await expect(startBrowserControlServerFromConfig()).resolves.not.toBeNull();
    }
  });

  it("lists the browser tool over MCP", async () => {
    const client = await connect();
    try {
      const { tools } = await client.listTools();
      expect(tools.map((tool) => tool.name)).toEqual(["browser"]);
      expect(tools[0]?.inputSchema).toMatchObject({ type: "object" });
      expect(tools[0]?.description).toContain("Control JT's browser");
      // No annotations: JT's gate treats the tool as open-world and asks in Guarded.
      expect(tools[0]?.annotations).toBeUndefined();
    } finally {
      await client.close();
    }
  });

  it("runs browser status through MCP", async () => {
    const client = await connect();
    try {
      const result = await client.callTool({
        name: "browser",
        arguments: { action: "status" },
        _meta: { threadId: "conversation-1" },
      });
      expect(result.isError).toBeFalsy();
      const text = (result.content as Array<{ type: string; text?: string }>)
        .map((block) => block.text ?? "")
        .join("\n");
      expect(text).toContain('"profile": "jt"');
      expect(text).toContain('"running": false');
    } finally {
      await client.close();
    }
  });

  it("reports an unknown tool as a tool error", async () => {
    const client = await connect();
    try {
      const result = await client.callTool({ name: "not-the-browser", arguments: {} });
      expect(result.isError).toBe(true);
      expect(JSON.stringify(result.content)).toContain("Unknown tool: not-the-browser");
    } finally {
      await client.close();
    }
  });

  it("refuses MCP requests without the token or with another token", async () => {
    const body = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" });
    const headers = {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    };
    const missing = await fetch(`${baseUrl}/mcp`, { method: "POST", headers, body });
    expect(missing.status).toBe(401);
    const wrong = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: { ...headers, authorization: "Bearer not-the-token" },
      body,
    });
    expect(wrong.status).toBe(401);
    await expect(connect("not-the-token")).rejects.toThrow();
  });

  it("refuses browser-origin mutations even with the token", async () => {
    const response = await fetch(`${baseUrl}/mcp`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${TOKEN}`,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        origin: "https://attacker.example",
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
    });
    expect(response.status).toBe(403);
    const crossSite = await fetch(`${baseUrl}/conversations/close`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${TOKEN}`,
        "content-type": "application/json",
        "sec-fetch-site": "cross-site",
      },
      body: JSON.stringify({ conversations: ["conversation-1"] }),
    });
    expect(crossSite.status).toBe(403);
  });

  it("tracks MCP opens by conversation and closes only that conversation's tabs", async () => {
    const conversations = ["conversation-1", "conversation-2"];
    browserIo.browserOpenTab.mockReset();
    browserIo.browserCloseTabByRawTargetId.mockReset().mockResolvedValue(undefined);
    const client = await connect();
    const closeConversation = async (conversation: string) => {
      const response = await fetch(`${baseUrl}/conversations/close`, {
        method: "POST",
        headers: { authorization: `Bearer ${TOKEN}`, "content-type": "application/json" },
        body: JSON.stringify({ conversations: [conversation, " ", 7] }),
      });
      expect(response.status).toBe(200);
      return await response.json();
    };
    try {
      for (const [index, conversation] of conversations.entries()) {
        browserIo.browserOpenTab.mockResolvedValueOnce({
          targetId: `target-${index + 1}`,
          title: "Example",
          url: "https://example.com/",
          resolvedProfile: "jt",
          ownership: { status: "non-durable", reason: "browser-identity-unavailable" },
        });
        const result = await client.callTool({
          name: "browser",
          arguments: { action: "open", targetUrl: "https://example.com/" },
          _meta: { threadId: conversation },
        });
        expect(result.isError).toBeFalsy();
        // Workers need a machine-readable identity even though page text stays wrapped.
        expect(result.structuredContent).toEqual({ targetId: `target-${index + 1}` });
        expect(JSON.stringify(result.content)).toContain("EXTERNAL_UNTRUSTED_CONTENT");
      }

      await expect(closeConversation("conversation-1")).resolves.toEqual({ closed: 1 });
      expect(browserIo.browserCloseTabByRawTargetId).toHaveBeenCalledExactlyOnceWith(
        undefined,
        "target-1",
        { profile: "jt" },
      );
      await expect(closeConversation("conversation-1")).resolves.toEqual({ closed: 0 });
      expect(browserIo.browserCloseTabByRawTargetId).toHaveBeenCalledTimes(1);

      await expect(closeConversation("conversation-2")).resolves.toEqual({ closed: 1 });
      expect(browserIo.browserCloseTabByRawTargetId).toHaveBeenNthCalledWith(
        2,
        undefined,
        "target-2",
        { profile: "jt" },
      );
      expect(browserIo.browserCloseTabByRawTargetId).toHaveBeenCalledTimes(2);
    } finally {
      await client.close();
      await closeTrackedBrowserTabsForSessions({
        sessionKeys: conversations,
        closeTab: async () => {},
      });
    }
  });
});

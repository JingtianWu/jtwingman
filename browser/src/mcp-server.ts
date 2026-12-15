// The browser tool served over MCP to JT's backend, on the control server's loopback port and
// behind its token. Every conversation shares this one browser runtime.
import { randomUUID } from "node:crypto";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/streamableHttp.js";
import { CallToolRequestSchema, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import type { Express } from "express";
import type { AnyAgentTool } from "#host/agent-harness-runtime";
import { formatErrorMessage } from "#host/error-runtime";
import { coerceChatContentText, isToolResultError } from "#host/mcp-tools";
import {
  isRecord,
  normalizeOptionalLowercaseString,
  readStringField,
} from "#host/string-coerce-runtime";
import { createBrowserTool } from "./browser-tool.js";

/** JT's backend names the calling conversation under this key of each call's `_meta`. */
const CONVERSATION_META_KEY = "threadId";

type CallBrowserToolParams = {
  name: string;
  arguments?: unknown;
  _meta?: unknown;
};

function toMcpContentBlock(block: unknown): unknown {
  if (!isRecord(block)) {
    return { type: "text", text: coerceChatContentText(block) };
  }
  if (block.type !== "image") {
    return block;
  }

  if (typeof block.data === "string" && typeof block.mimeType === "string") {
    return block;
  }

  const source = block.source;
  if (
    isRecord(source) &&
    source.type === "base64" &&
    typeof source.data === "string" &&
    typeof source.media_type === "string"
  ) {
    return {
      type: "image",
      data: source.data,
      mimeType: source.media_type,
    };
  }

  return { type: "text", text: coerceChatContentText(block) };
}

function resolveJsonSchemaForTool(tool: AnyAgentTool): Record<string, unknown> {
  const params = tool.parameters;
  if (params && typeof params === "object" && "type" in params) {
    return params as Record<string, unknown>;
  }
  return { type: "object", properties: {} };
}

/** MCP list and call handlers for the browser tool; each call runs for its conversation. */
export function createBrowserMcpHandlers() {
  return {
    listTools: async () => {
      const tool = createBrowserTool();
      return {
        tools: [
          {
            name: tool.name,
            description: tool.description ?? "",
            inputSchema: resolveJsonSchemaForTool(tool),
          },
        ],
      };
    },
    callTool: async (params: CallBrowserToolParams, signal?: AbortSignal) => {
      const conversation = normalizeOptionalLowercaseString(
        readStringField(isRecord(params._meta) ? params._meta : undefined, CONVERSATION_META_KEY),
      );
      const tool = createBrowserTool(conversation ? { agentSessionKey: conversation } : undefined);
      if (params.name !== tool.name) {
        return {
          content: [{ type: "text", text: `Unknown tool: ${params.name}` }],
          isError: true,
        };
      }
      try {
        const result = await tool.execute(`mcp-${randomUUID()}`, params.arguments ?? {}, signal);
        const isError = isToolResultError(result);
        const rawContent =
          result && typeof result === "object" && "content" in result
            ? (result as { content?: unknown }).content
            : result;
        // Keep the opened tab's identity available to the worker's ownership gate. Page
        // content (including title and URL) stays in the wrapped text, not this metadata.
        const opened =
          !isError && isRecord(params.arguments) && params.arguments.action === "open"
            ? result.details
            : undefined;
        const tabIdentity = isRecord(opened)
          ? Object.fromEntries(
              ["targetId", "suggestedTargetId", "tabId", "label"].flatMap((key) =>
                typeof opened[key] === "string" ? [[key, opened[key]]] : [],
              ),
            )
          : undefined;
        return {
          content: Array.isArray(rawContent)
            ? rawContent.map(toMcpContentBlock)
            : [{ type: "text", text: coerceChatContentText(rawContent) }],
          ...(tabIdentity ? { structuredContent: tabIdentity } : {}),
          ...(isError ? { isError: true } : {}),
        };
      } catch (err) {
        return {
          content: [{ type: "text", text: `Tool error: ${formatErrorMessage(err)}` }],
          isError: true,
        };
      }
    },
  };
}

/** Serves MCP at `/mcp` (Streamable HTTP, one stateless exchange per request). */
export function registerBrowserMcpRoute(app: Express) {
  const handlers = createBrowserMcpHandlers();
  app.all("/mcp", async (req, res) => {
    const server = new Server(
      { name: "jt-browser", version: "1.0.0" },
      { capabilities: { tools: {} } },
    );
    server.setRequestHandler(ListToolsRequestSchema, async () => await handlers.listTools());
    server.setRequestHandler(
      CallToolRequestSchema,
      async (request, extra) =>
        (await handlers.callTool(request.params, extra.signal)) as Awaited<
          ReturnType<typeof handlers.callTool>
        > & { content: Array<Record<string, unknown>> },
    );
    const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined });
    res.on("close", () => {
      void transport.close();
      void server.close();
    });
    await server.connect(transport);
    await transport.handleRequest(req, res, req.body);
  });
}

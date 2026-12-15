/** Node-compatible WebSocket transport and observer ticket helpers. */
import { WebSocket as NativeWebSocket } from "../../packages/gateway-client/src/websocket.js";

// Preserve the shipped constructor overloads; TLS typing stays internal.
export const WebSocket: typeof import("ws").WebSocket = NativeWebSocket;
export type WebSocket = import("ws").WebSocket;

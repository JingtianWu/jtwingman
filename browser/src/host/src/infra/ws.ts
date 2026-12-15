import { rawDataToString as gatewayRawDataToString } from "../../packages/gateway-client/src/websocket-data.js";
import type WebSocket from "ws";

// Keep the declaration owner stable for the shipped webhook-ingress SDK export;
// WebSocket conversion itself lives in the gateway-client helpers.
export function rawDataToString(
  data: WebSocket.RawData,
  encoding: BufferEncoding = "utf8",
): string {
  return gatewayRawDataToString(data, encoding);
}

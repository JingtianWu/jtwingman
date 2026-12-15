// Probes local ports and reports listener availability.
import net from "node:net";
import { toErrorObject } from "./errors.js";
type ListenOnPortParams = {
  /** TCP port to probe; `0` lets the OS allocate an available ephemeral port. */
  port: number;
  /** Optional host/interface to bind during the probe. */
  host?: string;
  /** Whether the probe should request an exclusive server handle from Node. */
  exclusive?: boolean;
  /** Cancels an in-flight bind, including hostname resolution. */
  signal?: AbortSignal;
};

/** Opens and closes an ephemeral listener, returning the allocated port. */
export function tryListenOnPort(params: ListenOnPortParams & { port: 0 }): Promise<number>;
/** Opens and closes a temporary listener to verify that an explicit port can be bound. */
export function tryListenOnPort(params: ListenOnPortParams): Promise<void>;
export async function tryListenOnPort(params: ListenOnPortParams): Promise<number | void> {
  if (params.signal?.aborted) {
    throw params.signal.reason;
  }
  const listenOptions: net.ListenOptions = { port: params.port };
  if (params.host) {
    listenOptions.host = params.host;
  }
  if (typeof params.exclusive === "boolean") {
    listenOptions.exclusive = params.exclusive;
  }
  if (params.signal) {
    listenOptions.signal = params.signal;
  }
  return await new Promise<number | void>((resolve, reject) => {
    const clearAbort = () => params.signal?.removeEventListener("abort", onAbort);
    const onAbort = () => {
      clearAbort();
      reject(toErrorObject(params.signal?.reason, "Port probe aborted"));
    };
    params.signal?.addEventListener("abort", onAbort, { once: true });
    const tester = net
      .createServer()
      .once("error", (error) => {
        clearAbort();
        reject(error);
      })
      .once("listening", () => {
        const address = tester.address();
        if (!address || typeof address === "string") {
          tester.close(() => {
            clearAbort();
            reject(new Error("expected TCP listener address"));
          });
          return;
        }
        // Binding succeeded; close immediately so the real server can claim the same port.
        tester.close(() => {
          clearAbort();
          resolve(params.port === 0 ? address.port : undefined);
        });
      })
      .listen(listenOptions);
  });
}

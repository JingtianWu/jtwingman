// Response readers do not depend on inbound request lifecycle or logging policy.
import { consumeResponseBytes } from "../../packages/normalization-core/src/response-bytes.js";
import {
  withResponseBodyIdleTimeout,
  withResponseBodyTimeout,
} from "./http-response-body-timeout.js";

/** Requests cancellation only when no consumer has started reading the body. */
export async function cancelUnreadResponseBody(response: Response | undefined): Promise<void> {
  if (response && !response.bodyUsed) {
    // A capture tee must not delay errors or the caller's bounded dispatcher release.
    void response.body?.cancel().catch(() => undefined);
  }
}

type ReadResponsePrefixResult = {
  materializeBuffer: () => Buffer;
  size: number;
  truncated: boolean;
};

export type ReadResponseTextPrefixOptions = {
  signal?: AbortSignal;
  chunkTimeoutMs?: number;
  onIdleTimeout?: (params: { chunkTimeoutMs: number }) => Error;
  /** Static timeout or lazy resolver evaluated immediately before body consumption. */
  timeoutMs?: number | (() => number);
  onTimeout?: (params: { timeoutMs: number }) => Error;
};

type ReadResponsePrefixOptions = ReadResponseTextPrefixOptions & {
  stopAtLimit?: boolean;
};

async function readResponsePrefixFromReader(
  reader: ReadableStreamDefaultReader<Uint8Array>,
  maxBytes: number,
  options?: ReadResponsePrefixOptions,
): Promise<ReadResponsePrefixResult> {
  const chunks: Uint8Array[] = [];
  const result = await withResponseBodyIdleTimeout(
    reader,
    options?.chunkTimeoutMs || undefined,
    options?.onIdleTimeout,
    (refreshTimeout) =>
      consumeResponseBytes({
        maxBytes,
        stopAtLimit: options?.stopAtLimit,
        read: () => {
          refreshTimeout?.();
          return reader.read();
        },
        onChunk: (chunk) => chunks.push(chunk),
        onLimit: () => {
          // Capture tees must not delay bounded dispatcher release.
          void reader.cancel().catch(() => undefined);
        },
      }),
  );

  return {
    // Full-body readers reject overflow before allocating a contiguous copy.
    // MiB limits can yield fractional bytes; retained slices contain only whole bytes.
    materializeBuffer: () => Buffer.concat(chunks, Math.floor(Math.min(result.size, maxBytes))),
    ...result,
  };
}

async function readResponsePrefix(
  response: Response,
  maxBytes: number,
  options?: ReadResponsePrefixOptions,
): Promise<ReadResponsePrefixResult> {
  if (!Number.isFinite(maxBytes) || maxBytes < 0) {
    throw new RangeError(`maxBytes must be a non-negative finite number: ${maxBytes}`);
  }
  let timeoutMs: number | undefined;
  try {
    timeoutMs = typeof options?.timeoutMs === "function" ? options.timeoutMs() : options?.timeoutMs;
  } catch (error) {
    void response.body?.cancel(error).catch(() => undefined);
    throw error;
  }
  const body = response.body;
  if (!body || typeof body.getReader !== "function") {
    return await withResponseBodyTimeout({
      timeoutMs,
      onTimeout: options?.onTimeout,
      signal: options?.signal,
      cancel: async (error) => await body?.cancel(error),
      read: async () => {
        const fallback = Buffer.from(await response.arrayBuffer());
        const truncated = fallback.length > maxBytes;
        return {
          materializeBuffer: () => (truncated ? fallback.subarray(0, maxBytes) : fallback),
          size: fallback.length,
          truncated,
        };
      },
    });
  }

  const reader = body.getReader();
  try {
    return await withResponseBodyTimeout({
      timeoutMs,
      onTimeout: options?.onTimeout,
      signal: options?.signal,
      cancel: async (error) => await reader.cancel(error),
      read: async () => await readResponsePrefixFromReader(reader, maxBytes, options),
    });
  } finally {
    reader.releaseLock();
  }
}

/** Reads a response body under byte, idle, and overall timeout bounds. */
export async function readResponseWithLimit(
  response: Response,
  maxBytes: number,
  options?: ReadResponseTextPrefixOptions & {
    onOverflow?: (params: { size: number; maxBytes: number; res: Response }) => Error;
  },
): Promise<Buffer> {
  const onOverflow = options?.onOverflow;
  const prefix = await readResponsePrefix(response, maxBytes, {
    signal: options?.signal,
    chunkTimeoutMs: options?.chunkTimeoutMs,
    onIdleTimeout: options?.onIdleTimeout,
    timeoutMs: options?.timeoutMs,
    onTimeout: options?.onTimeout,
  });
  if (prefix.truncated) {
    throw onOverflow
      ? onOverflow({ size: prefix.size, maxBytes, res: response })
      : new Error(`Content too large: ${prefix.size} bytes (limit: ${maxBytes} bytes)`);
  }
  return prefix.materializeBuffer();
}

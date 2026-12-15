import { readResponseWithLimit, type ReadResponseTextPrefixOptions } from "../infra/http-body.js";
const PROVIDER_RESPONSE_MAX_BYTES = 16 * 1024 * 1024;
/** Shared timeout and byte-limit options for provider response consumption. */
type ProviderResponseReadOptions = ReadResponseTextPrefixOptions & {
  maxBytes?: number;
  onOverflow?: (params: { size: number; maxBytes: number; res: Response }) => Error;
  /** Credentials that must not appear in malformed-response diagnostics. */
  requestHeaders?: HeadersInit;
};

function readProviderResponseBytes(
  response: Response,
  label: string,
  kind: string,
  opts?: ProviderResponseReadOptions,
): Promise<Buffer> {
  return readResponseWithLimit(response, opts?.maxBytes ?? PROVIDER_RESPONSE_MAX_BYTES, {
    ...opts,
    chunkTimeoutMs: opts?.chunkTimeoutMs ?? 30_000,
    onIdleTimeout:
      opts?.onIdleTimeout ??
      (({ chunkTimeoutMs }) =>
        new Error(`${label}: response body stalled for ${chunkTimeoutMs}ms`)),
    onOverflow:
      opts?.onOverflow ??
      (({ maxBytes: limit }) => new Error(`${label}: ${kind} response exceeds ${limit} bytes`)),
  });
}

/**
 * Parses a provider JSON response under a byte cap and wraps malformed JSON with the caller's label.
 *
 * The body is read through the same bounded reader as binary responses so a provider that streams an
 * unbounded JSON body cannot force the runtime to buffer the whole payload before parsing.
 */
export async function readProviderJsonResponse<T>(
  response: Response,
  label: string,
  opts?: ProviderResponseReadOptions,
): Promise<T> {
  const bytes = await readProviderResponseBytes(response, label, "JSON", opts);
  try {
    return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)) as T;
  } catch (cause) {
    // oxlint-disable-next-line preserve-caught-error -- Parser causes can quote partial credentials; header-bearing failures must omit them.
    throw new Error(
      `${label}: malformed JSON response`,
      opts?.requestHeaders ? undefined : { cause },
    );
  }
}

// One HTTP media type, with token or quoted parameters (including escaped codec
// commas) and empty parameter slots. Fetch combines repeated headers with commas
// outside those quotes.

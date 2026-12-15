import { normalizeOptionalString } from "../../packages/normalization-core/src/string-coerce.js";

export function readTrimmedStringAlias(
  record: Readonly<Record<string, unknown>>,
  keys: readonly string[],
): string | undefined {
  for (const key of keys) {
    const value = normalizeOptionalString(record[key]);
    if (value !== undefined) {
      return value;
    }
  }
  return undefined;
}

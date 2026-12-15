// A long paste kept as a text file of its own: its name, how long a text may be to go back into
// the text field, and where it goes when it does.

const PASTED_TEXT_NAME = "pasted-text.txt";
const PASTED_TEXT_NAME_PATTERN = /^pasted-text(-\d+)?\.txt$/;

/** Texts up to this many tokens can be shown in the text field. */
const SHOW_IN_TEXT_FIELD_TOKENS = 5000;
const BYTES_PER_TOKEN = 4;

/**
 * Two pastes must never look like the same file, so each takes the next free name:
 * `pasted-text.txt`, `pasted-text-2.txt`, …
 */
export function nextPastedTextName(taken: ReadonlySet<string>): string {
  let candidate = PASTED_TEXT_NAME;
  let suffix = 1;
  while (taken.has(candidate)) {
    suffix += 1;
    candidate = `pasted-text-${suffix}.txt`;
  }
  return candidate;
}

/** A sent file the composer made from a paste. */
export function isPastedTextFile(name: string, mimeType: string | null | undefined): boolean {
  return PASTED_TEXT_NAME_PATTERN.test(name) && (mimeType ?? "text/plain").split(";", 1)[0]?.trim() === "text/plain";
}

/** Tokens as the backend estimates them: one for every four bytes of UTF-8, rounded up. */
function estimatedTokens(text: string): number {
  return Math.ceil(new TextEncoder().encode(text).length / BYTES_PER_TOKEN);
}

export function canShowInTextField(text: string): boolean {
  return estimatedTokens(text) <= SHOW_IN_TEXT_FIELD_TOKENS;
}

/** A text moved into the field goes at the end, after a blank line. */
export function appendPastedTextToDraft(draft: string, text: string): string {
  if (!draft.trim()) {
    return text;
  }
  return `${draft.replace(/\s+$/u, "")}\n\n${text}`;
}

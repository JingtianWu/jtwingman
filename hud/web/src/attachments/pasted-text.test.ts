import { expect, it } from "vitest";
import { appendPastedTextToDraft, canShowInTextField, nextPastedTextName } from "./pasted-text.ts";

it("lets a text back into the field up to 5,000 tokens as the backend counts them", () => {
  // The backend counts one token for every four bytes of UTF-8, rounded up.
  expect(canShowInTextField("a".repeat(20_000))).toBe(true);
  expect(canShowInTextField("a".repeat(20_001))).toBe(false);
  // "é" takes two bytes.
  expect(canShowInTextField("é".repeat(10_000))).toBe(true);
  expect(canShowInTextField(`${"é".repeat(10_000)}a`)).toBe(false);
});

it("names each paste so that two never look like the same file", () => {
  expect(nextPastedTextName(new Set())).toBe("pasted-text.txt");
  expect(nextPastedTextName(new Set(["pasted-text.txt"]))).toBe("pasted-text-2.txt");
  expect(nextPastedTextName(new Set(["pasted-text.txt", "pasted-text-2.txt", "notes.txt"]))).toBe(
    "pasted-text-3.txt",
  );
});

it("puts text moved back into the field at the end, after a blank line", () => {
  expect(appendPastedTextToDraft("", "moved")).toBe("moved");
  expect(appendPastedTextToDraft("  \n", "moved")).toBe("moved");
  expect(appendPastedTextToDraft("Draft first line  \n", "moved")).toBe("Draft first line\n\nmoved");
});

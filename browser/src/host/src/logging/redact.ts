import { isSensitiveUrlQueryParamName } from "../../packages/net-policy/src/redact-sensitive-url.js";
import { sliceUtf16Safe } from "../../packages/normalization-core/src/utf16-slice.js";
import { redactStructuredAuthHeaders } from "../../packages/acp-core/src/structured-auth-redaction.js";
import type { ServiceConfig } from "../../config-contracts.js";
import { compileConfigRegex } from "../security/config-regex.js";
import { readLoggingConfig } from "./config.js";
import { replacePatternBounded } from "./redact-bounded.js";
import { type RedactionEdit } from "./redact-edit-composition.js";
import { isFullContextToolPayloadRedaction } from "./redact-internal.js";
import { type RedactionCapture } from "./redact-json.js";
import {
  getSecretCaptureStart,
  selectSecretCapture,
  parseRedactPatternSource,
  readRedactMatch,
  redactPemBlock,
  replaceRedactPattern,
  type RedactMatch,
  type RedactPattern,
  type ResolvedRedactPattern,
} from "./redact-pattern-runtime.js";
import {
  AWS_SECRET_ACCESS_KEY_MATCHER,
  BASE64_SAFE_TOKEN_BOUNDARY,
  BODY_SECRET_KEYS,
  CHUNK_UNSAFE_PATTERN_SOURCES,
  DEFAULT_REDACT_PATTERNS,
  FORM_AWARE_EQUALS_ASSIGNMENT_PATTERN_SOURCES,
  FORM_BODY_KEY_INVISIBLE_CHARS,
  IDENTIFIER_SAFE_TOKEN_BOUNDARY,
  SHELL_REFERENCE_PRESERVING_PATTERN_SOURCES,
  TOOL_PAYLOAD_AMBIGUOUS_ASSIGNMENT_PATTERNS,
  TOOL_PAYLOAD_REDACT_PATTERNS,
} from "./redact-patterns.js";
import { PEM_REDACT_MATCHER, PEM_REDACT_PATTERN_SOURCE } from "./redact-pem.js";
import { startRedactionMeasurement } from "./redact-performance.js";
import { couldMatchDefaultRedactPatterns } from "./redact-prefilter.js";
import { redactRegisteredSecretValues } from "./secret-redaction-registry.js";
type RedactSensitiveMode = "off" | "tools";
type LoggingConfig = ServiceConfig["logging"];

const DEFAULT_REDACT_MODE: RedactSensitiveMode = "tools";
const DEFAULT_REDACT_MIN_LENGTH = 18;
const DEFAULT_REDACT_KEEP_START = 6;
const DEFAULT_REDACT_KEEP_END = 4;
const shellReferencePreservingPatterns = new WeakSet<ResolvedRedactPattern>();
// Patterns whose left-context assertions or complete token can cross a chunk boundary must run
// against the full string; chunking can invent a `^` boundary or split the secret itself.
const chunkUnsafePatterns = new WeakSet<ResolvedRedactPattern>();
const formAwareEqualsAssignmentPatterns = new WeakSet<ResolvedRedactPattern>();
const sourceAssignmentPatterns = new WeakSet<ResolvedRedactPattern>();
let defaultResolvedPatterns: ResolvedRedactPattern[] | undefined;
let toolPayloadResolvedPatterns: ResolvedRedactPattern[] | undefined;

const FORM_BODY_KEY_OBFUSCATION_RE = new RegExp(
  String.raw`[${FORM_BODY_KEY_INVISIBLE_CHARS}+]`,
  "gu",
);
const FORM_BODY_KEY_SEPARATOR_RE = /[\p{C}\p{Z}\u115F\u1160\u3164\uFFA0+]/gu;
const FORM_BODY_PERCENT_ESCAPE_RE = /%[0-9A-Fa-f]{2}/u;
const FORM_BODY_KEY = String.raw`[${FORM_BODY_KEY_INVISIBLE_CHARS}+]*(?:[A-Za-z_]|%[0-9A-Fa-f]{2})(?:[A-Za-z0-9_.-]|%[0-9A-Fa-f]{2}|[${FORM_BODY_KEY_INVISIBLE_CHARS}+])*`;
const FORM_BODY_VALUE = "[^&\\s<>]*";
const URL_QUERY_VALUE = "[^&#\\s<>]*";
const FORM_BODY_PAIR = String.raw`${FORM_BODY_KEY}=${FORM_BODY_VALUE}`;
const FORM_BODY_RE = new RegExp(String.raw`^${FORM_BODY_PAIR}(?:&${FORM_BODY_PAIR})+$`, "u");
const FORM_BODY_SUBSTRING_RE = new RegExp(
  String.raw`(^|[\s:({\[,="'` + "`" + String.raw`])(${FORM_BODY_PAIR}(?:&${FORM_BODY_PAIR})+)`,
  "gu",
);
const ENCODED_FORM_PAIR_RE = new RegExp(
  String.raw`(^|[\s:({\[,="'` + "`" + String.raw`&])(${FORM_BODY_KEY})=(${FORM_BODY_VALUE})`,
  "gu",
);
const FORM_BODY_CONTEXT_SINGLE_PAIR_RE = new RegExp(
  String.raw`(\b(?:body|form(?:[-_\s]?body)?)\s*[:=]\s*(["'\x60]?))(${FORM_BODY_KEY})=(${FORM_BODY_VALUE})(["'\x60]?)`,
  "giu",
);
const URL_QUERY_PAIR_RE = new RegExp(
  String.raw`([?&])(${FORM_BODY_KEY})=(${URL_QUERY_VALUE})`,
  "gu",
);
const SECRET_VALUE_TRAILING_DELIMITER_RE = /(["'`,;)}\]]+)$/u;
const SECRET_VALUE_SUFFIX_RE = /^["'`,;)}\]]*$/u;
const SECRET_VALUE_QUOTE_CHARS = new Set(['"', "'", "`"]);
const FORM_BODY_LINE_BREAK_SPLIT_RE = /(\r\n|\r|\n)/u;
const FORM_BODY_LINE_BREAK_SEGMENT_RE = /^(?:\r\n|\r|\n)$/u;
type RedactOptions = {
  mode?: RedactSensitiveMode;
  patterns?: readonly RedactPattern[];
  sensitiveFieldPatterns?: readonly RedactPattern[];
};

type ResolvedRedactOptions = {
  mode: RedactSensitiveMode;
  patterns: ResolvedRedactPattern[];
};

function normalizeMode(value?: string): RedactSensitiveMode {
  return value === "off" ? "off" : DEFAULT_REDACT_MODE;
}

function parsePattern(raw: RedactPattern): ResolvedRedactPattern | null {
  if (raw === PEM_REDACT_PATTERN_SOURCE) {
    return PEM_REDACT_MATCHER;
  }
  if (typeof raw !== "string" && !(raw instanceof RegExp)) {
    return raw;
  }
  let pattern: RegExp | null = null;
  if (raw instanceof RegExp) {
    if (raw.flags.includes("g")) {
      pattern = raw;
    } else {
      pattern = new RegExp(raw.source, `${raw.flags}g`);
    }
  } else if (raw.trim()) {
    pattern = compileConfigRegex(...parseRedactPatternSource(raw))?.regex ?? null;
  }
  if (pattern && typeof raw === "string" && SHELL_REFERENCE_PRESERVING_PATTERN_SOURCES.has(raw)) {
    shellReferencePreservingPatterns.add(pattern);
  }
  if (pattern && typeof raw === "string" && TOOL_PAYLOAD_AMBIGUOUS_ASSIGNMENT_PATTERNS.has(raw)) {
    sourceAssignmentPatterns.add(pattern);
  }
  if (pattern && typeof raw === "string" && FORM_AWARE_EQUALS_ASSIGNMENT_PATTERN_SOURCES.has(raw)) {
    formAwareEqualsAssignmentPatterns.add(pattern);
  }
  if (
    pattern &&
    typeof raw === "string" &&
    (raw.startsWith(BASE64_SAFE_TOKEN_BOUNDARY) ||
      raw.startsWith(IDENTIFIER_SAFE_TOKEN_BOUNDARY) ||
      CHUNK_UNSAFE_PATTERN_SOURCES.has(raw))
  ) {
    chunkUnsafePatterns.add(pattern);
  }
  return pattern;
}

function resolvePatterns(value?: readonly RedactPattern[]): ResolvedRedactPattern[] {
  if (value === TOOL_PAYLOAD_REDACT_PATTERNS) {
    toolPayloadResolvedPatterns ??= TOOL_PAYLOAD_REDACT_PATTERNS.map(parsePattern).filter(
      (re): re is ResolvedRedactPattern => Boolean(re),
    );
    return toolPayloadResolvedPatterns;
  }
  if (!value?.length || value === DEFAULT_REDACT_PATTERNS) {
    defaultResolvedPatterns ??= DEFAULT_REDACT_PATTERNS.map(parsePattern).filter(
      (re): re is ResolvedRedactPattern => Boolean(re),
    );
    return defaultResolvedPatterns;
  }
  return [
    ...new Set([
      ...value.map(parsePattern).filter((re): re is ResolvedRedactPattern => Boolean(re)),
      AWS_SECRET_ACCESS_KEY_MATCHER,
    ]),
  ];
}

function usesBuiltInRedactPatterns(value?: readonly RedactPattern[]): boolean {
  return (
    !value?.length || value === DEFAULT_REDACT_PATTERNS || value === TOOL_PAYLOAD_REDACT_PATTERNS
  );
}

function maskToken(token: string): string {
  if (token === "***") {
    return token;
  }
  if (token.length < DEFAULT_REDACT_MIN_LENGTH) {
    return "***";
  }
  const start = sliceUtf16Safe(token, 0, DEFAULT_REDACT_KEEP_START);
  const end = sliceUtf16Safe(token, -DEFAULT_REDACT_KEEP_END);
  return `${start}…${end}`;
}

function splitSecretValueForMask(token: string): {
  maskable: string;
  suffix: string;
  maskStart: number;
  maskEnd: number;
} {
  const openingQuote = token[0] ?? "";
  const contentStart = SECRET_VALUE_QUOTE_CHARS.has(openingQuote) ? 1 : 0;
  if (contentStart) {
    const closingQuoteIndex = token.lastIndexOf(openingQuote);
    if (closingQuoteIndex > 0) {
      const suffix = token.slice(closingQuoteIndex + 1);
      if (SECRET_VALUE_SUFFIX_RE.test(suffix)) {
        return {
          maskable: token.slice(1, closingQuoteIndex),
          suffix,
          maskStart: 0,
          maskEnd: closingQuoteIndex + 1,
        };
      }
    }
  }

  const content = token.slice(contentStart);
  const trailingDelimiter = content.match(SECRET_VALUE_TRAILING_DELIMITER_RE)?.[1] ?? "";
  const maskable =
    trailingDelimiter && trailingDelimiter.length < content.length
      ? content.slice(0, -trailingDelimiter.length)
      : content;
  return {
    maskable,
    suffix: maskable === content ? "" : trailingDelimiter,
    maskStart: 0,
    maskEnd: contentStart + maskable.length,
  };
}

function splitFormAwareCredentialValue(token: string): { secret: string; suffix: string } {
  const pairBoundary = token.search(/&[A-Za-z_][A-Za-z0-9_.-]*=/u);
  return pairBoundary < 0
    ? { secret: token, suffix: "" }
    : { secret: token.slice(0, pairBoundary), suffix: token.slice(pairBoundary) };
}

function maskSecretValue(token: string, options?: { hinted?: boolean }): string {
  const { maskable, suffix } = splitSecretValueForMask(token);
  return `${options?.hinted ? maskToken(maskable) : "***"}${suffix}`;
}

function normalizeSensitiveKeyName(value: string): string {
  const stripped = value.replace(FORM_BODY_KEY_SEPARATOR_RE, "");
  try {
    return decodeURIComponent(stripped)
      .replace(FORM_BODY_KEY_SEPARATOR_RE, "")
      .toLowerCase()
      .replaceAll("-", "_");
  } catch {
    return stripped.toLowerCase().replaceAll("-", "_");
  }
}

function isSensitiveBodyKey(key: string): boolean {
  return isSensitiveUrlQueryParamName(key) || BODY_SECRET_KEYS.has(normalizeSensitiveKeyName(key));
}

function hasEncodedOrInvisibleFormKey(key: string): boolean {
  return (
    FORM_BODY_PERCENT_ESCAPE_RE.test(key) || key.replace(FORM_BODY_KEY_OBFUSCATION_RE, "") !== key
  );
}

type SensitiveAssignmentKind = "form" | "url" | "encoded" | "context";

// Visit one grammar pass in source order. The sinks keep replacement and original-offset
// coverage separate; later text passes still detect assignments in the rewritten text.
function visitSensitiveAssignments(
  text: string,
  kind: SensitiveAssignmentKind,
  visit: (start: number, end: number, maskable: string) => void,
): void {
  if (!text || (kind === "url" && !text.includes("?"))) {
    return;
  }
  if (
    kind === "encoded" &&
    !text.includes("%") &&
    text.replace(FORM_BODY_KEY_OBFUSCATION_RE, "") === text
  ) {
    return;
  }
  if (kind === "context" && !/[=:]/u.test(text)) {
    return;
  }
  const visitPair = (key: string, token: string, valueOffset: number): void => {
    if (kind === "encoded" && !hasEncodedOrInvisibleFormKey(key)) {
      return;
    }
    if (!isSensitiveBodyKey(key)) {
      return;
    }
    const { maskable, maskStart, maskEnd } = splitSecretValueForMask(token);
    visit(valueOffset + maskStart, valueOffset + maskEnd, maskable);
  };
  if (kind === "form") {
    let cursor = 0;
    for (const pair of text.split("&")) {
      const equalsIndex = pair.indexOf("=");
      if (equalsIndex >= 0) {
        visitPair(
          pair.slice(0, equalsIndex),
          pair.slice(equalsIndex + 1),
          cursor + equalsIndex + 1,
        );
      }
      cursor += pair.length + 1;
    }
    return;
  }
  const pattern =
    kind === "url"
      ? URL_QUERY_PAIR_RE
      : kind === "encoded"
        ? ENCODED_FORM_PAIR_RE
        : FORM_BODY_CONTEXT_SINGLE_PAIR_RE;
  const keyIndex = kind === "context" ? 3 : 2;
  // These private synchronous sinks cannot re-enter the scanner. Release regex state on errors too.
  pattern.lastIndex = 0;
  try {
    for (let match = pattern.exec(text); match; match = pattern.exec(text)) {
      const prefix = match[1] ?? "";
      const key = match[keyIndex] ?? "";
      visitPair(key, match[keyIndex + 1] ?? "", match.index + prefix.length + key.length + 1);
    }
  } finally {
    pattern.lastIndex = 0;
  }
}

type PreparationEditSink = (edits: RedactionEdit[]) => void;

function redactAssignmentValues(
  text: string,
  kind: SensitiveAssignmentKind,
  onEdits?: PreparationEditSink,
): string {
  const parts: string[] = [];
  const edits: RedactionEdit[] = [];
  let cursor = 0;
  visitSensitiveAssignments(text, kind, (start, end, maskable) => {
    const replacement = kind === "url" ? maskToken(maskable) : "***";
    parts.push(text.slice(cursor, start), replacement);
    if (onEdits) {
      edits.push({ start, end, replacement });
    }
    cursor = end;
  });
  if (edits.length > 0) {
    onEdits?.(edits);
  }
  return parts.length > 0 ? parts.join("") + text.slice(cursor) : text;
}

function redactFormBodyLine(text: string, onEdits?: PreparationEditSink): string {
  if (!text) {
    return text;
  }
  const contextRedacted = redactAssignmentValues(
    redactAssignmentValues(text, "encoded", onEdits),
    "context",
    onEdits,
  );
  if (!contextRedacted.includes("&")) {
    return contextRedacted;
  }
  if (FORM_BODY_RE.test(contextRedacted)) {
    return redactAssignmentValues(contextRedacted, "form", onEdits);
  }
  const substringEdits: RedactionEdit[] = [];
  const redacted = contextRedacted.replace(
    FORM_BODY_SUBSTRING_RE,
    (match, prefix: string, body: string, offset: number) => {
      const redactedBody = redactAssignmentValues(
        body,
        "form",
        onEdits
          ? (edits) => {
              for (const edit of edits) {
                substringEdits.push({
                  ...edit,
                  start: offset + prefix.length + edit.start,
                  end: offset + prefix.length + edit.end,
                });
              }
            }
          : undefined,
      );
      return redactedBody === body ? match : `${prefix}${redactedBody}`;
    },
  );
  if (substringEdits.length > 0) {
    onEdits?.(substringEdits);
  }
  return redactAssignmentValues(
    redactAssignmentValues(redacted, "encoded", onEdits),
    "context",
    onEdits,
  );
}

function redactFormBody(text: string, onEdits?: PreparationEditSink): string {
  // Every form grammar requires a literal assignment separator, including encoded keys.
  if (!text.includes("=")) {
    return text;
  }
  if (FORM_BODY_LINE_BREAK_SPLIT_RE.test(text)) {
    let offset = 0;
    return text
      .split(FORM_BODY_LINE_BREAK_SPLIT_RE)
      .map((segment) => {
        const result = FORM_BODY_LINE_BREAK_SEGMENT_RE.test(segment)
          ? segment
          : redactFormBodyLine(
              segment,
              onEdits
                ? (edits) =>
                    onEdits(
                      edits.map((edit) => ({
                        ...edit,
                        start: offset + edit.start,
                        end: offset + edit.end,
                      })),
                    )
                : undefined,
            );
        offset += result.length;
        return result;
      })
      .join("");
  }
  return redactFormBodyLine(text, onEdits);
}

function isShellReferenceToKey(key: string, value: string): boolean {
  if (!/^[A-Z_][A-Z0-9_]*$/.test(key)) {
    return false;
  }
  const bare = value.match(/^\$([A-Z_][A-Z0-9_]*)$/);
  if (bare) {
    return bare[1] === key;
  }
  const braced = value.match(/^\$\{([A-Z_][A-Z0-9_]*)(?::[-=?+])?\}$/);
  return braced?.[1] === key;
}

function readEnvAssignmentKey(match: string): string | undefined {
  return match.match(/\b([A-Z_][A-Z0-9_]*)\b\s*[=:]/)?.[1];
}

function shouldPreserveShellReferenceMatch(match: string, token: string): boolean {
  const key = readEnvAssignmentKey(match);
  return key ? isShellReferenceToKey(key, token) : false;
}

function isEmptyShellParameterExpansionTail(token: string): boolean {
  return /^[-=?+]\}$/.test(token);
}

function prepareRedactionCapture(
  { match, groups, input, offset, replacement: policyReplacement }: RedactMatch,
  pattern: ResolvedRedactPattern,
  preserveSourceAssignment?: (text: string, offset: number) => boolean,
): RedactionCapture | undefined {
  if (match.includes("PRIVATE KEY-----")) {
    return {
      start: offset,
      end: offset + match.length,
      value: match,
      redact: (target) => ({
        start: target.start,
        end: target.end,
        value: target.value,
        replacement: policyReplacement ?? redactPemBlock(target.value, "…redacted…"),
      }),
    };
  }
  const selected = selectSecretCapture(match, groups);
  if (selected.value === "***") {
    return undefined;
  }
  const tokenIndex =
    selected.value === match ? 0 : getSecretCaptureStart(pattern, input, match, offset, selected);
  if (tokenIndex < 0) {
    return undefined;
  }
  const start = offset + tokenIndex;
  return {
    start,
    end: start + selected.value.length,
    value: selected.value,
    redact: (target) => {
      const token = target.value;
      if (
        sourceAssignmentPatterns.has(pattern) &&
        preserveSourceAssignment?.(
          input,
          offset + getSecretCaptureStart(pattern, input, match, offset, selected),
        )
      ) {
        return undefined;
      }
      const formAwareValue = formAwareEqualsAssignmentPatterns.has(pattern)
        ? splitFormAwareCredentialValue(token)
        : { secret: token, suffix: "" };
      // An earlier pass (form-body or quoted-assignment masking) may already have replaced this
      // value with ***; re-masking would strip its quote wrapper around the placeholder.
      if (splitSecretValueForMask(formAwareValue.secret).maskable === "***") {
        return undefined;
      }
      const isShellReferencePattern = shellReferencePreservingPatterns.has(pattern);
      // Preserve shell variable references (e.g. `MY_TOKEN=$MY_TOKEN`) for assignment patterns
      // registered as shell-reference-preserving, so non-secret expansions that merely echo the
      // assignment key are not masked.
      if (
        isShellReferencePattern &&
        (shouldPreserveShellReferenceMatch(match, token) ||
          isEmptyShellParameterExpansionTail(token))
      ) {
        return undefined;
      }
      // Assignment values can legitimately include trailing shell/structural characters
      // (e.g. `${VAR:-default}`); mask the captured token whole so those characters count toward the
      // retained hint instead of being exposed by delimiter-aware masking.
      // Source goes through both the guard and SQLite. Full assignment masks keep
      // those copies identical; diagnostic hints otherwise shrink on the second pass.
      const masked =
        policyReplacement ??
        (preserveSourceAssignment && sourceAssignmentPatterns.has(pattern)
          ? maskSecretValue(token)
          : isShellReferencePattern
            ? maskToken(token)
            : `${maskSecretValue(formAwareValue.secret, { hinted: true })}${formAwareValue.suffix}`);
      return { start: target.start, end: target.end, replacement: masked };
    },
  };
}

function redactMatch(
  match: RedactMatch,
  pattern: ResolvedRedactPattern,
  preserveSourceAssignment?: (text: string, offset: number) => boolean,
): string {
  const capture = prepareRedactionCapture(match, pattern, preserveSourceAssignment);
  const edit = capture?.redact(capture);
  return edit
    ? match.match.slice(0, edit.start - match.offset) +
        edit.replacement +
        match.match.slice(edit.end - match.offset)
    : match.match;
}

export function redactText(
  text: string,
  patterns: ResolvedRedactPattern[],
  options?: {
    fullContext?: boolean;
    preserveSourceAssignment?: (text: string, offset: number) => boolean;
  },
): string {
  const finishMeasurement = startRedactionMeasurement("text");
  let outcome: "ok" | "error" = "error";
  try {
    let next = redactFormBody(
      redactAssignmentValues(redactStructuredAuthHeaders(text, "***"), "url"),
    );
    let pattern: ResolvedRedactPattern;
    const replace = (match: RedactMatch) =>
      redactMatch(match, pattern, options?.preserveSourceAssignment);
    const replaceRegex = (...args: unknown[]) => replace(readRedactMatch(args));
    // Each replacement finishes synchronously before this invocation advances its pattern.
    for (pattern of patterns) {
      next =
        pattern instanceof RegExp && !options?.fullContext && !chunkUnsafePatterns.has(pattern)
          ? replacePatternBounded(next, pattern, replaceRegex)
          : replaceRedactPattern(next, pattern, replace, replaceRegex);
    }
    outcome = "ok";
    return next;
  } finally {
    finishMeasurement?.(outcome, text.length, patterns.length);
  }
}

function resolveConfigRedaction(): RedactOptions {
  const cfg = readLoggingConfig();
  return {
    mode: DEFAULT_REDACT_MODE,
    patterns: cfg?.redactPatterns,
  };
}

export function resolveRedactOptions(options?: RedactOptions): ResolvedRedactOptions {
  const resolved = options ?? resolveConfigRedaction();
  const mode = normalizeMode(resolved.mode);
  return { mode, patterns: mode === "off" ? [] : resolvePatterns(resolved.patterns) };
}

export function redactSensitiveText(text: string, options?: RedactOptions): string {
  if (!text) {
    return text;
  }
  const exactRedacted = redactRegisteredSecretValues(text, maskToken);
  return redactSensitiveTextWithOptions(exactRedacted, options ?? resolveConfigRedaction());
}

function redactSensitiveTextWithOptions(
  exactRedacted: string,
  resolvedOptions: RedactOptions,
): string {
  if (normalizeMode(resolvedOptions.mode) === "off") {
    return exactRedacted;
  }
  if (
    usesBuiltInRedactPatterns(resolvedOptions.patterns) &&
    !couldMatchDefaultRedactPatterns(exactRedacted)
  ) {
    return exactRedacted;
  }
  const resolved = resolveRedactOptions(resolvedOptions);
  return redactText(exactRedacted, resolved.patterns);
}

function resolveToolPayloadRedaction(
  loggingConfig: LoggingConfig | undefined = readLoggingConfig(),
): RedactOptions {
  const userPatterns = loggingConfig?.redactPatterns;
  const patterns =
    userPatterns && userPatterns.length > 0
      ? [...userPatterns, ...DEFAULT_REDACT_PATTERNS]
      : undefined;
  return { mode: "tools", patterns };
}

// Forces tools-mode so UI/tool payloads never inherit a caller-supplied "off"
// mode, and merges user `logging.redactPatterns` with the built-in defaults so
// both apply.
export function redactToolPayloadText(text: string): string {
  return redactToolPayloadTextWithConfig(text, readLoggingConfig());
}

function redactToolPayloadTextWithPolicy(
  text: string,
  loggingConfig: LoggingConfig | undefined,
  options: RedactOptions,
): string {
  if (!text) {
    return text;
  }
  if (!isFullContextToolPayloadRedaction(loggingConfig)) {
    return redactSensitiveText(text, options);
  }
  const resolved = resolveRedactOptions(options);
  return redactText(redactRegisteredSecretValues(text, maskToken), resolved.patterns, {
    fullContext: true,
  });
}

export function redactToolPayloadTextWithConfig(
  text: string,
  loggingConfig?: LoggingConfig,
): string {
  return redactToolPayloadTextWithPolicy(
    text,
    loggingConfig,
    resolveToolPayloadRedaction(loggingConfig),
  );
}

// Model-visible tool output commonly contains source code, so its assignment matching is
// intentionally narrower than diagnostic and logging redaction.
// Match the complete batch, preserving JSON syntax through the transport's scalar editor.
/* oxlint-disable max-lines -- TODO: split this grandfathered oversized file. */

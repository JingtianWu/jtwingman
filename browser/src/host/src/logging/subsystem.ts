// The browser service's logger: one line per record on stderr, which JT's backend keeps in its
// log. Records are redacted before they leave the process.
import { redactSensitiveText } from "./redact.js";

export type LogLevel = "trace" | "debug" | "info" | "warn" | "error" | "fatal";

const LEVEL_ORDER: Record<LogLevel, number> = {
  trace: 10,
  debug: 20,
  info: 30,
  warn: 40,
  error: 50,
  fatal: 60,
};

/** Minimum level written; `JT_BROWSER_LOG_LEVEL` overrides the default `info`. */
function minimumLevel(): number {
  const configured = process.env.JT_BROWSER_LOG_LEVEL?.trim().toLowerCase();
  return configured && configured in LEVEL_ORDER
    ? LEVEL_ORDER[configured as LogLevel]
    : LEVEL_ORDER.info;
}

export type SubsystemLogger = {
  subsystem: string;
  isEnabled: (level: LogLevel, target?: "any" | "console" | "file") => boolean;
  trace: (message: string, meta?: Record<string, unknown>) => void;
  debug: (message: string, meta?: Record<string, unknown>) => void;
  info: (message: string, meta?: Record<string, unknown>) => void;
  warn: (message: string, meta?: Record<string, unknown>) => void;
  error: (message: string, meta?: Record<string, unknown>) => void;
  fatal: (message: string, meta?: Record<string, unknown>) => void;
  raw: (message: string) => void;
  child: (name: string) => SubsystemLogger;
};

function normalizeSubsystemLabel(subsystem?: string | null): string {
  if (typeof subsystem !== "string") {
    return "unknown";
  }
  const normalized = subsystem.trim();
  return normalized.length > 0 ? normalized : "unknown";
}

function write(
  level: LogLevel,
  subsystem: string,
  message: string,
  meta?: Record<string, unknown>,
) {
  if (LEVEL_ORDER[level] < minimumLevel()) {
    return;
  }
  let line = `${new Date().toISOString()} ${level.toUpperCase()} ${subsystem}: ${message}`;
  if (meta && Object.keys(meta).length > 0) {
    try {
      line += ` ${JSON.stringify(meta)}`;
    } catch {
      // Unserializable metadata is dropped; the message itself still reaches the log.
    }
  }
  process.stderr.write(`${redactSensitiveText(line)}\n`);
}

/** Creates a logger for one subsystem of the browser service. */
export function createSubsystemLogger(subsystem: string): SubsystemLogger {
  const label = normalizeSubsystemLabel(subsystem);
  const logger: SubsystemLogger = {
    subsystem: label,
    isEnabled: (level) => LEVEL_ORDER[level] >= minimumLevel(),
    trace: (message, meta) => write("trace", label, message, meta),
    debug: (message, meta) => write("debug", label, message, meta),
    info: (message, meta) => write("info", label, message, meta),
    warn: (message, meta) => write("warn", label, message, meta),
    error: (message, meta) => write("error", label, message, meta),
    fatal: (message, meta) => write("fatal", label, message, meta),
    raw: (message) => process.stderr.write(`${redactSensitiveText(message)}\n`),
    child: (name) => createSubsystemLogger(`${label}/${normalizeSubsystemLabel(name)}`),
  };
  return logger;
}

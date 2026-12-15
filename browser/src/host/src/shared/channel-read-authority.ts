import { AsyncLocalStorage } from "node:async_hooks";
import { resolveGlobalSingleton } from "./global-singleton.js";

type ChannelReadResource = {
  key: string;
  settle: (accepted: boolean) => Promise<void>;
  assertCurrent?: () => void;
  onDelegated?: (assertCurrent?: () => void) => void;
};

type ChannelReadScope = {
  assertCurrent: () => void;
  signal?: AbortSignal;
  registerResource: (resource: ChannelReadResource) => void;
  delegateResource: (
    key: string,
    settle: (accepted: boolean, settleResource: ChannelReadResource["settle"]) => Promise<void>,
    assertCurrent?: () => void,
  ) => boolean;
  discardResource: (key: string) => Promise<boolean>;
};

const completionKey = Symbol.for("jt.channelReadAuthority.completion");
type ScopedReadAuthority = (() => void) & { [completionKey]?: ChannelReadScope };

// Host and installed-plugin SDK chunks must share the same invocation scope.
const authorityScope = resolveGlobalSingleton(
  Symbol.for("jt.channelReadAuthority"),
  () => new AsyncLocalStorage<ScopedReadAuthority>(),
);

/** Internal media ownership; the SDK continues to expose only the callable assertion. */
export function captureChannelReadScope(): ChannelReadScope | undefined {
  return authorityScope.getStore()?.[completionKey];
}

/** Preserve the read failure while reporting failures to release its owned output. */
export async function settleChannelReadResource(resource: ChannelReadResource, accepted: boolean) {
  try {
    await resource.settle(accepted);
  } catch (error) {
    try {
      const [{ createSubsystemLogger }, { redactToolPayloadText }] = await Promise.all([
        import("../logging/subsystem.js"),
        import("../logging/redact.js"),
      ]);
      const log = createSubsystemLogger("channels");
      const failures: unknown[] = error instanceof AggregateError ? error.errors : [error];
      for (const failure of failures) {
        log.error(`Channel read output cleanup failed: ${redactToolPayloadText(String(failure))}`);
      }
    } catch {
      console.error("Channel read output cleanup failed; diagnostic logger unavailable.");
    }
  }
}

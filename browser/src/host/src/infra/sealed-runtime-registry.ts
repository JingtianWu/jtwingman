type ResolveSecureTempRoot = typeof import("@openclaw/fs-safe/temp").resolveSecureTempRoot;

type SealedRuntime = { json5: unknown; resolveSecureTempRoot: ResolveSecureTempRoot };
let runtime: SealedRuntime | undefined;

export function getSealedRuntimeSecureTempRoot(): ResolveSecureTempRoot | undefined {
  return runtime?.resolveSecureTempRoot;
}

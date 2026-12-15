// Runtime launchers and the package build share these subprocess locations.
function runtimeProcessEntrypoint(modulePath: string) {
  return {
    currentModuleUrl: import.meta.url,
    sourceWorkerName: modulePath.startsWith("infra/")
      ? modulePath.slice("infra/".length)
      : `../${modulePath}`,
    distWorkerPath: `${modulePath}.js`,
  } as const;
}

export const runtimeProcessEntrypoints = {
  imageProcessor: runtimeProcessEntrypoint("media/image-processor.worker"),
} as const;

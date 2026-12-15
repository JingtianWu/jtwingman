// Builds the service: its sources bundled into `dist/`, with its npm packages left external
// and installed beside it. The image worker keeps the path the runtime resolves under `dist/`.
import { build } from "esbuild";

await build({
  entryPoints: {
    main: "src/main.ts",
    "media/image-processor.worker": "src/host/src/media/image-processor.worker.ts",
  },
  outdir: "dist",
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node24",
  packages: "external",
  logLevel: "warning",
});

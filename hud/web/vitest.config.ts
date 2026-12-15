import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.ts"],
    // Browser APIs jsdom lacks, answered as a page with nothing to report would.
    setupFiles: ["src/test-setup.ts"],
    // Panzoom's package names its UMD build as an ES module; resolve it as the page build does.
    server: { deps: { inline: ["@panzoom/panzoom"] } },
  },
});

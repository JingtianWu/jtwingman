import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["src/**/*.test.ts"],
    setupFiles: ["./vitest.setup.ts"],
    testTimeout: 30_000,
    // Real-browser hooks (launch, close) can outlast the 10 s default on a loaded machine.
    hookTimeout: 180_000,
  },
});

import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    setupFiles: ["src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
    globals: true,
    // Force React's development builds even when NODE_ENV is set in the
    // environment (act() requires them).
    env: { NODE_ENV: "test" },
  },
});

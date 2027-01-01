import { defineConfig } from "vitest/config";

/** The logic, without a browser. What a user does in one is tested in `e2e/`. */
export default defineConfig({
	test: { include: ["src/**/*.test.ts", "sw.test.js"] },
});

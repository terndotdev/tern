import { defineConfig, devices } from "@playwright/test";

const port = Number(process.env.TERN_E2E_PORT ?? 4320);

/**
 * What a user does, in a real browser on the files a release ships. Logic has its tests in
 * `src/` (docs/web.md, "Tests").
 */
export default defineConfig({
	testDir: "e2e",
	outputDir: "e2e-results",
	forbidOnly: Boolean(process.env.CI),
	fullyParallel: true,
	// A test that passes only sometimes is a bug to find, in CI too.
	retries: 0,
	reporter: process.env.CI ? [["github"], ["list"]] : "list",
	use: {
		baseURL: `http://localhost:${port}`,
		locale: "en-US",
		// The tests stand in for the server on the page's own requests, which a service worker
		// would make itself.
		serviceWorkers: "block",
		screenshot: "only-on-failure",
		trace: "retain-on-failure",
	},
	projects: [
		{
			name: "chromium",
			use: {
				...devices["Desktop Chrome"],
				viewport: { width: 1440, height: 900 },
			},
		},
		{
			name: "webkit",
			use: {
				...devices["Desktop Safari"],
				viewport: { width: 1440, height: 900 },
			},
		},
	],
	webServer: {
		command: "node e2e/server.ts",
		env: { PORT: String(port) },
		url: `http://localhost:${port}/`,
	},
});

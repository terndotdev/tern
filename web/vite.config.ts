import { defineConfig } from "vite";

export default defineConfig({
	build: {
		assetsInlineLimit: 0,
		manifest: true,
	},
	server: {
		host: "127.0.0.1",
		fs: { allow: [".", "../assets/icons"] },
		proxy: { "^/\\.well-known/tern/environment$": "http://127.0.0.1:4319" },
	},
});

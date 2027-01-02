import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

/** Builds the page of every control, which the browser tests alone open. No release has it. */
export default defineConfig({
	plugins: [tailwindcss()],
	root: import.meta.dirname,
	base: "/gallery/",
	logLevel: "error",
	build: {
		outDir: "../../dist-gallery",
		emptyOutDir: true,
		assetsInlineLimit: 0,
	},
});

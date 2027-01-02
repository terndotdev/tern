import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

/**
 * Builds the page of every control and those of a terminal, an editor, a diff and a device, which
 * the browser tests alone open. No release has them.
 */
export default defineConfig({
	plugins: [tailwindcss()],
	root: import.meta.dirname,
	base: "/gallery/",
	logLevel: "error",
	build: {
		outDir: "../../dist-gallery",
		emptyOutDir: true,
		assetsInlineLimit: 0,
		rolldownOptions: {
			input: [
				"index.html",
				"terminal.html",
				"editor.html",
				"diff.html",
				"device.html",
			],
		},
	},
});

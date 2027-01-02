import { readdirSync, readFileSync } from "node:fs";
import { expect, test } from "vitest";

const read = (path: string) =>
	readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const hex = /#[0-9a-f]{3,8}\b/gi;
const theme = new Set(read("src/theme.css").match(hex));

test("nothing names a color but the theme", () => {
	const styles = readdirSync(new URL(".", import.meta.url), {
		recursive: true,
		encoding: "utf8",
	}).filter((path) => /\.(css|tsx)$/.test(path) && path !== "theme.css");
	expect(styles).toContain("styles.css");
	expect(styles).toContain("frame.tsx");
	for (const path of styles) {
		const css = read(`src/${path}`)
			// A shadow is black at some strength in every theme.
			.replaceAll(/rgb\(0 0 0 \/ \d+%\)/g, "");
		const named = css.match(/#[0-9a-f]{3,8}\b|\b(?:rgb|hsl|oklch)a?\(/gi);
		expect(named, path).toBeNull();
	}
});

test("what shows before or without the page's styles has the theme's colors", () => {
	for (const path of ["index.html", "public/manifest.webmanifest", "sw.js"]) {
		const colors = read(path).match(hex) ?? [];
		expect(colors.length, path).toBeGreaterThan(0);
		for (const color of colors) expect(theme, path).toContain(color);
	}
});

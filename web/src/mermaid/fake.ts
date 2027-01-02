import type { Palette } from "./draw";

/**
 * A dark theme's colors, for tests. scripts/check-mermaid-module.mjs hands them to the built
 * module, which takes no others than it knows and misses none: so `Palette` is the same on
 * both sides.
 */
export const palette: Palette = {
	dark: true,
	text: "#f0f0f1",
	line: "#a0a0a1",
	background: "#080809",
	fill: "#101011",
	border: "#202021",
	group: "#040405",
	parts: ["#3080ff", "#0d9489", "#d97707", "#9333eb", "#e11d49", "#65a30e"],
	info: "#3080fe",
	danger: "#ef4445",
	warning: "#f59e0c",
};

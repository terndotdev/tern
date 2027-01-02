import type { ITheme } from "@xterm/xterm";

/** Where each color comes from, by the desktop's names (docs/ui.md, "Terminal"). */
const colors = {
	foreground: "--color-foreground",
	background: "--color-background",
	cursor: "--color-caret",
	cursorAccent: "--color-background",
	selectionBackground: "--color-selection",
	scrollbarSliderBackground: "--color-scrollbar-thumb",
	scrollbarSliderHoverBackground: "--color-scrollbar-thumb-hover",
	scrollbarSliderActiveBackground: "--color-scrollbar-thumb-hover",
	black: "--color-terminal-black",
	red: "--color-terminal-red",
	green: "--color-terminal-green",
	yellow: "--color-terminal-yellow",
	blue: "--color-terminal-blue",
	magenta: "--color-terminal-magenta",
	cyan: "--color-terminal-cyan",
	white: "--color-terminal-white",
	brightBlack: "--color-terminal-bright-black",
	brightRed: "--color-terminal-bright-red",
	brightGreen: "--color-terminal-bright-green",
	brightYellow: "--color-terminal-bright-yellow",
	brightBlue: "--color-terminal-bright-blue",
	brightMagenta: "--color-terminal-bright-magenta",
	brightCyan: "--color-terminal-bright-cyan",
	brightWhite: "--color-terminal-bright-white",
} satisfies ITheme;

/**
 * The colors as they are at `host` now. xterm.js reads no variable and no `light-dark()`, so the
 * browser works them out first.
 */
export function colorsAt(host: HTMLElement): ITheme {
	const probe = host.appendChild(document.createElement("span"));
	const found = Object.entries(colors).map(([name, token]) => {
		probe.style.color = `var(${token})`;
		return [name, getComputedStyle(probe).color];
	});
	probe.remove();
	return Object.fromEntries(found);
}

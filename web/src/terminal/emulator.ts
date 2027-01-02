import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { colorsAt } from "./colors";
import { type Key, keyCodes, withControl } from "./keys";
import { onSend, openWithin } from "./policy";
import type { Session, Size } from "./session";
import { followTouch } from "./touch";
import { followField } from "./typing";

/** The most the server takes (`tern_protocol::terminal`). */
const most: Size = { cols: 1000, rows: 500 };

/** What macOS has Command do in a line of text, for the shell, as on the desktop. */
const withCommand: Record<string, string> = {
	ArrowLeft: "\x01",
	ArrowRight: "\x05",
	Backspace: "\x15",
};

/**
 * `text` without the marks that a program knows a paste by. One inside would end the paste early
 * and have the rest run as if it were typed.
 */
function withoutPasteMarks(text: string) {
	let left = text;
	// Taking one out can put another together.
	while (left.includes("\x1b[200~") || left.includes("\x1b[201~"))
		left = left.replaceAll("\x1b[200~", "").replaceAll("\x1b[201~", "");
	return left;
}

/** A terminal on the page. */
export type Emulator = {
	focus(): void;
	/** Presses a key that the keyboard may not have. */
	press(key: Key): void;
	/** Whether the next key has Control held. */
	holdControl(held: boolean): void;
	close(): void;
};

/**
 * Shows `session` in `host`, which takes its size from the page. `controlUsed` hears that a key
 * had the Control that `holdControl` held. `leave` takes the focus to what comes after the
 * terminal.
 *
 * Only `terminal.tsx` loads this module, and only once a terminal shows, as it brings xterm.js.
 */
export function openEmulator(
	host: HTMLElement,
	session: Session,
	{
		scrollback,
		label,
		muchOutput,
		controlUsed,
		leave,
	}: {
		scrollback: number;
		label: string;
		muchOutput: string;
		controlUsed: () => void;
		leave: () => void;
	},
): Emulator {
	// What it says to a screen reader once more came than it reads out.
	Terminal.strings.tooMuchOutput = muchOutput;
	const style = getComputedStyle(host);
	const fontSize = Number.parseFloat(style.fontSize);
	const terminal = new Terminal({
		theme: colorsAt(host),
		fontFamily: style.fontFamily,
		fontSize,
		// The desktop shows bold text in its own color.
		drawBoldTextInBrightColors: false,
		scrollback,
		// Without it a screen reader finds nothing here.
		screenReaderMode: true,
		// A program can put any address behind its words. xterm.js would ask in English, and open it.
		linkHandler: { activate() {} },
	});
	const removeStyles = openWithin(terminal, host);
	const fitter = new FitAddon();
	terminal.loadAddon(fitter);
	const { element, textarea: field } = terminal;
	if (!element || !field) throw new Error("xterm.js did not open");
	field.setAttribute("aria-label", label);

	const stop = new AbortController();
	const { signal } = stop;
	let control = false;
	let pasting = false;
	/** Whether the rows have their height, which takes a terminal that is in sight. */
	let spaced = false;
	/** Histories being read, in which the questions are old. */
	let replaying = 0;
	/** What fits, as the session last heard it. */
	let fitted: Size | undefined;
	/** The PTY's size, where the server said one. */
	let given: Size | undefined;
	let detach: (() => void) | undefined;

	onSend(terminal, (data, reply) => {
		if (reply) {
			if (!replaying) session.input(data, true);
			return;
		}
		// A paste is no key, and what the mouse did is none either.
		const mouse = data.startsWith("\x1b[<") || data.startsWith("\x1b[M");
		if (!control || pasting || mouse) {
			session.input(data, false);
			return;
		}
		control = false;
		controlUsed();
		// A phone's keyboard would go on with the letter as the start of a word.
		typing.endWord();
		session.input(withControl(data) ?? data, false);
	});
	// The old way to tell where the mouse is, whose bytes past ASCII no text can carry.
	terminal.onBinary((data) => {
		if ([...data].every((byte) => byte <= "\x7f")) session.input(data, false);
	});
	const typing = followField(
		host,
		field,
		(keys) => terminal.input(keys),
		() => matchMedia("(pointer: coarse)").matches,
	);

	terminal.attachCustomKeyEventHandler((event) => {
		const { key, type, metaKey, shiftKey, ctrlKey, altKey } = event;
		if (type !== "keydown") return true;
		const line = withCommand[key];
		if (line && metaKey && !shiftKey && !ctrlKey && !altKey) {
			event.preventDefault();
			terminal.input(line);
			return false;
		}
		// xterm.js sends nothing for these two. Ctrl and - stays the browser's, which zooms by it.
		const code = key === "/" || key === "^" ? withControl(key) : undefined;
		if (code && ctrlKey && !metaKey && !altKey) {
			event.preventDefault();
			terminal.input(code);
			return false;
		}
		// Tab is the shell's, so a keyboard needs another way out.
		if (key === "F6" && shiftKey && !metaKey && !ctrlKey && !altKey) {
			event.preventDefault();
			leave();
			return false;
		}
		return true;
	});
	host.addEventListener(
		"paste",
		(event) => {
			event.preventDefault();
			event.stopPropagation();
			const text = event.clipboardData?.getData("text/plain");
			if (!text) return;
			typing.endWord();
			pasting = true;
			terminal.paste(
				terminal.modes.bracketedPasteMode ? withoutPasteMarks(text) : text,
			);
			pasting = false;
		},
		{ capture: true, signal },
	);
	const stopTouch = followTouch(terminal, host);
	matchMedia("(prefers-color-scheme: dark)").addEventListener(
		"change",
		() => {
			terminal.options.theme = colorsAt(host);
		},
		{ signal },
	);

	function take({ cols, rows }: Size) {
		// A wide character has no place in less than two columns.
		terminal.resize(Math.max(2, cols), Math.max(1, rows));
	}
	function fit() {
		// Out of sight it has no size, and what it had still stands.
		if (!host.clientWidth || !host.clientHeight) return;
		if (!spaced) {
			// Rows are 1.25 times the size of their text. xterm.js counts from the font's own height.
			const screen = element?.querySelector(".xterm-screen");
			const natural = (screen?.clientHeight ?? 0) / terminal.rows;
			if (!natural) return;
			terminal.options.lineHeight = Math.max(1, (fontSize * 1.25) / natural);
			spaced = true;
		}
		const fits = fitter.proposeDimensions();
		if (!fits || !(fits.cols > 0 && fits.rows > 0)) return;
		const size = {
			cols: Math.min(fits.cols, most.cols),
			rows: Math.min(fits.rows, most.rows),
		};
		if (size.cols === fitted?.cols && size.rows === fitted.rows) return;
		fitted = size;
		// Where the PTY is smaller, a wider screen would not wrap where the shell expects it.
		if (!given) take(size);
		if (detach) session.fit(size);
		else
			detach = session.attach(
				{
					write: (data) => terminal.write(data),
					replay(history, size) {
						given = size;
						const next = size ?? fitted;
						if (next) take(next);
						// What came before it is read first, and its questions are not old.
						terminal.write("", () => {
							replaying++;
						});
						terminal.write(`\x1bc${history}`, () => {
							replaying--;
						});
					},
					clear: () => terminal.write("\x1bc"),
					resize(size) {
						given = size;
						take(size);
					},
				},
				size,
			);
	}
	// Tells the first size too.
	const observer = new ResizeObserver(fit);
	observer.observe(host);

	return {
		focus: () => terminal.focus(),
		press(key) {
			typing.endWord();
			// As if it were pressed, so that xterm.js says what it sends in the program's mode.
			field.dispatchEvent(
				new KeyboardEvent("keydown", {
					key,
					keyCode: keyCodes[key],
					ctrlKey: control,
					bubbles: true,
					cancelable: true,
				}),
			);
			typing.release();
		},
		holdControl(held) {
			control = held;
			// The key that comes is not about the word before it.
			typing.endWord();
		},
		close() {
			observer.disconnect();
			detach?.();
			stop.abort();
			typing.stop();
			stopTouch();
			terminal.dispose();
			removeStyles();
		},
	};
}

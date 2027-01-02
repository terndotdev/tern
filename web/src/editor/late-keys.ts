import { insertNewlineAndIndent } from "@codemirror/commands";
import type { EditorView } from "@codemirror/view";

/*
 * iOS says that Enter or Backspace was pressed, and a little later changes the text for it.
 * CodeMirror waits for that, and does what the key does itself when nothing came in 50 ms. Right
 * after a Korean syllable, or on a slow phone, iOS takes longer, and then the key counted twice.
 */

/** As CodeMirror tells it: an iPad says that it is a Mac. */
const isIos = () =>
	/Apple Computer/.test(navigator.vendor) &&
	(/Mobile\/\w+/.test(navigator.userAgent) || navigator.maxTouchPoints > 2);

const keys = ["Enter", "Backspace", "Delete"];

/** Has each of these keys count once in `view`, which is in `host`, until what it returns aborts. */
export function countLateKeys(host: HTMLElement, view: EditorView) {
	const stop = new AbortController();
	if (!isIos()) return stop;
	const options = { capture: true, signal: stop.signal };
	/** How far the last key is: iOS has yet to change the text, and CodeMirror wanted to. */
	let key: "pressed" | "late" | undefined;
	host.addEventListener(
		"keydown",
		(event) => {
			// The mark that CodeMirror has on what it makes itself.
			if (!("synthetic" in event)) {
				key =
					keys.includes(event.key) && !event.ctrlKey ? "pressed" : undefined;
			} else if (key) {
				key = "late";
				event.stopImmediatePropagation();
			}
		},
		options,
	);
	host.addEventListener(
		"beforeinput",
		(event) => {
			const late = key === "late";
			key = undefined;
			if (!late || !/^insert(?:LineBreak|Paragraph)$/.test(event.inputType))
				return;
			// By itself it would start the line without the space before it.
			event.preventDefault();
			insertNewlineAndIndent(view);
		},
		options,
	);
	return stop;
}

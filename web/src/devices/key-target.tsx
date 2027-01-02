import { type KeyboardEvent, type RefObject, useEffect, useRef } from "react";
import { retype } from "../terminal/typing";
import type { Input } from "./input";
import { keyOf } from "./keys";

type Props<Target> = {
	target: RefObject<Target | null>;
	/** What takes the keys, while the device takes input. */
	input: Input | undefined;
	label: string;
	/** Takes the focus to what comes after the screen. */
	leave: () => void;
};

/** Takes the focus away if that is what was pressed. Tab is the device's. */
function left(event: KeyboardEvent, leave: () => void) {
	const { key, shiftKey, metaKey, ctrlKey, altKey } = event;
	if (key !== "F6" || !shiftKey || metaKey || ctrlKey || altKey) return false;
	event.preventDefault();
	leave();
	return true;
}

/** Keeps a key that went to the device from the browser and from the rest of the page. */
function taken(event: KeyboardEvent) {
	event.preventDefault();
	event.stopPropagation();
}

/**
 * Takes the keys for a simulator, which makes the text of them itself. So it is no field: an input
 * method would take the keys there.
 */
export function PressedKeys({
	target,
	input,
	label,
	leave,
}: Props<HTMLDivElement>) {
	useEffect(() => {
		if (!input) return;
		const stop = new AbortController();
		const here = () => document.activeElement === target.current;
		// A paste beside a field goes to where the selection is, and not to the focus.
		document.addEventListener(
			"paste",
			(event) => {
				if (!here()) return;
				event.preventDefault();
				const text = event.clipboardData?.getData("text/plain");
				if (text) input.paste(text);
			},
			stop,
		);
		// Safari's menu offers to paste beside a field only where this asks for it.
		document.addEventListener(
			"beforepaste",
			(event) => here() && event.preventDefault(),
			stop,
		);
		return () => stop.abort();
	}, [input, target]);
	return (
		<div
			ref={target}
			role="application"
			aria-label={label}
			// biome-ignore lint/a11y/noNoninteractiveTabindex: it is worked by keys
			tabIndex={0}
			className="absolute inset-0 outline-none"
			onKeyDown={(event) => {
				if (left(event, leave) || !input) return;
				const pressed = keyOf(event.nativeEvent);
				if (pressed && input.key(pressed.name, pressed.held, pressed.typed))
					taken(event);
			}}
		/>
	);
}

/**
 * Ends the word in the field of `TypedKeys`. iOS goes on with a syllable that the page took out of
 * the field, and lets go of it only with the focus.
 */
export function endWord(field: HTMLTextAreaElement) {
	if (!field.value) return;
	const focused = document.activeElement === field;
	field.blur();
	if (focused) field.focus({ preventScroll: true });
}

/**
 * Takes the keys for an emulator, which takes text. So an input method works as in any field, and
 * what it made goes to the device once it is done, as on the desktop.
 */
export function TypedKeys({
	target,
	input,
	label,
	leave,
}: Props<HTMLTextAreaElement>) {
	/** What of the field's text the device has. */
	const known = useRef("");
	const composing = useRef(false);

	function forget(field: HTMLTextAreaElement) {
		field.value = "";
		known.current = "";
	}
	/** Sends what is new in the field. */
	function send(field: HTMLTextAreaElement) {
		// A keyboard of iOS takes a syllable away and puts a longer one there, so the word stays in
		// the field until something else ends it.
		const keys = retype(known.current, field.value);
		known.current = field.value;
		const none = { control: false, shift: false, alt: false };
		for (const part of keys.split(/([\x7f\r])/)) {
			if (part === "\x7f") input?.key("backspace", none, "Backspace");
			else if (part === "\r") input?.key("enter", none, "Enter");
			else if (part) input?.text(part);
		}
		if (!input || /\s$/.test(field.value)) forget(field);
	}
	return (
		<textarea
			ref={target}
			aria-label={label}
			className="pointer-events-none absolute inset-0 resize-none opacity-0"
			// A tap on the device is no reason for a phone to bring up its own keyboard over it.
			inputMode="none"
			autoCapitalize="off"
			autoComplete="off"
			autoCorrect="off"
			spellCheck={false}
			onKeyDown={(event) => {
				if (left(event, leave) || !input) return;
				const { isComposing, keyCode } = event.nativeEvent;
				if (isComposing || keyCode === 229) return;
				const pressed = keyOf(event.nativeEvent);
				if (!pressed || pressed.held.control || pressed.held.alt) return;
				if (!input.key(pressed.name, pressed.held, pressed.typed)) return;
				taken(event);
				endWord(event.currentTarget);
			}}
			onInput={(event) => {
				if (!composing.current) send(event.currentTarget);
			}}
			onCompositionStart={() => {
				composing.current = true;
			}}
			onCompositionEnd={(event) => {
				composing.current = false;
				send(event.currentTarget);
			}}
			onPaste={(event) => {
				event.preventDefault();
				const text = event.clipboardData.getData("text/plain");
				if (text) input?.paste(text);
			}}
			onBlur={(event) => {
				composing.current = false;
				forget(event.currentTarget);
			}}
		/>
	);
}

import type { Modifiers } from "./input";

/** Whether Command is what commands go by here, and not Control (`PRIMARY_IS_CONTROL`). */
export const apple = /Macintosh|iPhone|iPad/.test(
	globalThis.navigator?.userAgent,
);

/** The desktop's names for the keys that type nothing, and for the space bar. */
const named: Record<string, string> = {
	Enter: "enter",
	Escape: "escape",
	Backspace: "backspace",
	Tab: "tab",
	" ": "space",
	Home: "home",
	PageUp: "pageup",
	Delete: "delete",
	End: "end",
	PageDown: "pagedown",
	ArrowRight: "right",
	ArrowLeft: "left",
	ArrowDown: "down",
	ArrowUp: "up",
};

/** The signs of a US keyboard, by the place of their key. */
const signs: Record<string, string> = {
	Minus: "-",
	Equal: "=",
	BracketLeft: "[",
	BracketRight: "]",
	Backslash: "\\",
	Semicolon: ";",
	Quote: "'",
	Backquote: "`",
	Comma: ",",
	Period: ".",
	Slash: "/",
};

/** What the key at the place `code` types on a US keyboard, without Shift. */
const onUsKeyboard = (code: string) =>
	/^(?:Key|Digit)(.)$/.exec(code)?.[1].toLowerCase() ?? signs[code];

/**
 * What tells of a key by its place alone: a letter that is not Latin, the won sign on the key of
 * the backquote, and a key that an input method or the browser keeps to itself. Any other sign, such
 * as é or €, is on no US keyboard, and the key at its place there is another.
 */
const elsewhere = /^(?:(?!\p{Script=Latin})\p{L}|₩|Process|Unidentified)$/u;

type Pressed = Pick<
	KeyboardEvent,
	| "key"
	| "code"
	| "shiftKey"
	| "ctrlKey"
	| "altKey"
	| "metaKey"
	| "getModifierState"
>;

/**
 * The key as the desktop names it, and what is held with it. `undefined` for a shortcut of the
 * browser or the system, and for a key that types what no US keyboard has.
 *
 * As on the desktop, a key is the character it types, and the one at its place where the keyboard
 * has no Latin letters, such as a Korean one. Which of these a device has, and what it is sent for
 * them, is the shared code's to say (`simulator_keys.rs`, `android/input.rs`).
 */
export function keyOf(event: Pressed, isApple = apple) {
	const { key, code, shiftKey, ctrlKey, altKey, metaKey } = event;
	// Windows and Linux hold Control and Alt while AltGr types a sign, such as an @ in German. On a
	// Mac, Firefox calls Option that.
	const typesSign = !isApple && event.getModifierState("AltGraph");
	if (metaKey || (ctrlKey && !isApple && !typesSign)) return undefined;
	const held: Modifiers = {
		control: ctrlKey && !typesSign,
		shift: shiftKey,
		alt: altKey && !typesSign,
	};
	const ascii = /^[!-~]$/.test(key);
	let name: string | undefined = named[key];
	// On a Mac, Option types another sign, and the device is to hold it with the key itself.
	if (!name && ascii && !(held.alt && isApple)) {
		name = key;
		// Such a sign has its Shift in it.
		if (!/[a-z]/i.test(key)) held.shift = false;
	}
	if (!name && (elsewhere.test(key) || (held.alt && isApple)))
		name = onUsKeyboard(code);
	if (!name) return undefined;
	if (/^[a-z]$/i.test(name)) {
		name = name.toLowerCase();
		held.shift = shiftKey !== event.getModifierState("CapsLock");
	}
	return { name, held, typed: key };
}

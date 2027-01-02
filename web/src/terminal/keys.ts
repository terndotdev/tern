/** The keys that a phone's keyboard has not, by their names in a `KeyboardEvent`. */
export type Key =
	"Escape" | "Tab" | "ArrowLeft" | "ArrowDown" | "ArrowUp" | "ArrowRight";

/** What browsers number them, which is what xterm.js goes by. */
export const keyCodes: Record<Key, number> = {
	Escape: 27,
	Tab: 9,
	ArrowLeft: 37,
	ArrowDown: 40,
	ArrowUp: 38,
	ArrowRight: 39,
};

/** What Control makes of a key that is no letter, as on the desktop (`tern_terminal::keys`). */
const others: Record<string, string> = {
	" ": "\0",
	"@": "\0",
	"2": "\0",
	"[": "\x1b",
	"3": "\x1b",
	"\\": "\x1c",
	"4": "\x1c",
	"]": "\x1d",
	"5": "\x1d",
	"^": "\x1e",
	"6": "\x1e",
	_: "\x1f",
	"-": "\x1f",
	"/": "\x1f",
	"7": "\x1f",
	"?": "\x7f",
	"8": "\x7f",
	// Backspace.
	"\x7f": "\b",
};

/** The letters of a Korean keyboard, where a to z are. */
const korean = "ㅁㅠㅊㅇㄷㄹㅎㅗㅑㅓㅏㅣㅡㅜㅐㅔㅂㄱㄴㅅㅕㅍㅈㅌㅛㅋ";

/**
 * What `text`, as a phone's keyboard typed it, is with Control held. `undefined` for what Control
 * makes nothing of. As on a keyboard with a Control key, a Korean letter counts as the one that
 * is on the same key.
 */
export function withControl(text: string) {
	const at = korean.indexOf(text);
	const key =
		text.length === 1 && at >= 0 ? String.fromCharCode(97 + at) : text;
	return /^[a-z]$/i.test(key)
		? String.fromCharCode(key.charCodeAt(0) & 0x1f)
		: others[key];
}

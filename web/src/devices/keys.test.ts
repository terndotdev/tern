import { expect, test } from "vitest";
import { keyOf } from "./keys";

type Given = Partial<Parameters<typeof keyOf>[0]>;

/** A key as `+`-joined words: what is held with it, and its name. */
function named(given: Given, on: string[] = [], isApple = true) {
	const found = keyOf(
		{
			...{ key: "", code: "", shiftKey: false, ctrlKey: false },
			...{ altKey: false, metaKey: false },
			getModifierState: (name) => on.includes(name),
			...given,
		},
		isApple,
	);
	if (!found) return undefined;
	const { control, shift, alt } = found.held;
	return [control && "control", shift && "shift", alt && "alt", found.name]
		.filter(Boolean)
		.join("+");
}

test("a key has the desktop's name", () => {
	expect(named({ key: "a", code: "KeyA" })).toBe("a");
	expect(named({ key: "A", code: "KeyA", shiftKey: true })).toBe("shift+a");
	expect(named({ key: "Enter", code: "NumpadEnter" })).toBe("enter");
	expect(named({ key: " ", code: "Space", ctrlKey: true })).toBe(
		"control+space",
	);
	expect(named({ key: "ArrowLeft", code: "ArrowLeft", altKey: true })).toBe(
		"alt+left",
	);
	expect(named({ key: "F5", code: "F5" })).toBeUndefined();
	expect(named({ key: "Shift", code: "ShiftLeft" })).toBeUndefined();
});

test("Caps Lock writes capitals, and Shift small letters then", () => {
	const caps = ["CapsLock"];
	expect(named({ key: "A", code: "KeyA" }, caps)).toBe("shift+a");
	expect(named({ key: "a", code: "KeyA", shiftKey: true }, caps)).toBe("a");
	expect(named({ key: "1", code: "Digit1" }, caps)).toBe("1");
});

test("a sign is the one the keyboard types, wherever its key is", () => {
	expect(named({ key: "?", code: "Slash", shiftKey: true })).toBe("?");
	// In French the digits take Shift, and a US keyboard would make a ! of that.
	expect(named({ key: "1", code: "Digit1", shiftKey: true })).toBe("1");
	// In German @ is on the key of Q.
	const at = { key: "@", code: "KeyQ", ctrlKey: true, altKey: true };
	expect(named(at, ["AltGraph"], false)).toBe("@");
});

test("a keyboard without Latin letters types by the place of its keys", () => {
	expect(named({ key: "ㅎ", code: "KeyG" })).toBe("g");
	expect(named({ key: "ㄲ", code: "KeyR", shiftKey: true })).toBe("shift+r");
	expect(named({ key: "ж", code: "Semicolon" })).toBe(";");
	expect(named({ key: "Process", code: "KeyG" })).toBe("g");
	// A US keyboard has no key for it, and the one at its place is another.
	expect(named({ key: "é", code: "Digit2" })).toBeUndefined();
	expect(named({ key: "£", code: "Digit3", shiftKey: true })).toBeUndefined();
	const euro = { key: "€", code: "KeyE", ctrlKey: true, altKey: true };
	expect(named(euro, ["AltGraph"], false)).toBeUndefined();
	expect(named({ key: "Dead", code: "Backquote" })).toBeUndefined();
	// A Korean keyboard has it where the backquote is.
	expect(named({ key: "₩", code: "Backquote" })).toBe("`");
});

test("Option is held with the key and not with what it types on a Mac", () => {
	expect(named({ key: "å", code: "KeyA", altKey: true })).toBe("alt+a");
	expect(named({ key: "Dead", code: "KeyE", altKey: true })).toBe("alt+e");
	// Firefox calls it AltGr.
	const option = { key: "ArrowLeft", code: "ArrowLeft", altKey: true };
	expect(named(option, ["AltGraph"])).toBe("alt+left");
	expect(named({ key: "a", code: "KeyA", altKey: true }, [], false)).toBe(
		"alt+a",
	);
});

test("shortcuts stay with the browser", () => {
	expect(named({ key: "v", code: "KeyV", metaKey: true })).toBeUndefined();
	const control = { key: "t", code: "KeyT", ctrlKey: true };
	expect(named(control, [], false)).toBeUndefined();
	expect(named(control)).toBe("control+t");
});

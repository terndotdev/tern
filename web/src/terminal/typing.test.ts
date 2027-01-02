import { expect, test } from "vitest";
import { withControl } from "./keys";
import { retype } from "./typing";

const filler = "\u200b";

test("a change of the field is told as the keys that make it", () => {
	expect(retype("", "a")).toBe("a");
	expect(retype("ㅎ", "하")).toBe("\x7f하");
	expect(retype("그", "글하")).toBe("\x7f글하");
	expect(retype("git sta", "git status ")).toBe("tus ");
	expect(retype("teh ", "the ")).toBe("\x7f\x7f\x7fhe ");
	expect(retype("ls", "ls\n")).toBe("\r");
	expect(retype("same", "same")).toBe("");
});

test("one Backspace takes a whole character, however many units it has", () => {
	expect(retype("🍎🍊", "🍎")).toBe("\x7f");
	expect(retype("🍎", "🍊")).toBe("\x7f🍊");
	// The marks on a character go with it.
	expect(retype("a❤️", "a")).toBe("\x7f");
	expect(retype("e\u0301", "e")).toBe("\x7fe");
});

test("what stands in an empty field is a character of the shell's to delete, and no text", () => {
	expect(retype(filler, `${filler}a`)).toBe("a");
	expect(retype(filler, "")).toBe("\x7f");
	expect(retype(`${filler}ab`, `${filler}a`)).toBe("\x7f");
	// Some keyboards put their text in its place.
	expect(retype(filler, "a")).toBe("a");
	expect(retype(`${filler}ab`, "")).toBe("\x7f\x7f");
});

test("Control makes of a key what it does on a keyboard that has one", () => {
	expect(withControl("c")).toBe("\x03");
	expect(withControl("C")).toBe("\x03");
	expect(withControl("[")).toBe("\x1b");
	expect(withControl(" ")).toBe("\0");
	expect(withControl("?")).toBe("\x7f");
	// On the key of c, of z and of a.
	expect(withControl("ㅊ")).toBe("\x03");
	expect(withControl("ㅋ")).toBe("\x1a");
	expect(withControl("ㅁ")).toBe("\x01");
	expect(withControl("/")).toBe("\x1f");
	expect(withControl("\x7f")).toBe("\b");
	for (const text of ["", "1", "가", "cd", "\x1b[A", "ㅁㅠ"])
		expect(withControl(text)).toBeUndefined();
});

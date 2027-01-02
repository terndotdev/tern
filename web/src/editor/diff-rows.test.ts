import { expect, test } from "vitest";
import { type DiffLine, sideBySide } from "./diff-rows";

/** Lines as git writes them, without their numbers. */
function diff(...lines: string[]): DiffLine[] {
	const kinds = {
		"@": "hunk",
		" ": "context",
		"+": "added",
		"-": "removed",
		"\\": "noNewline",
	} as const;
	return lines.map((line) => ({
		kind: kinds[line[0] as keyof typeof kinds],
		text: line.slice(1),
	}));
}
const shown = (lines: DiffLine[]) =>
	sideBySide(lines).map(({ left, right }) => [left?.text, right?.text]);

test("what was added is beside what it took the place of", () => {
	expect(shown(diff("@1", " a", "-b", "-c", "+d", " e", "+f"))).toEqual([
		["1", "1"],
		["a", "a"],
		["b", "d"],
		["c", undefined],
		["e", "e"],
		[undefined, "f"],
	]);
});

test("a change right after another one starts on a row of its own", () => {
	expect(shown(diff("-a", "+b", "+c", "-d", "+e"))).toEqual([
		["a", "b"],
		[undefined, "c"],
		["d", "e"],
	]);
});

test("the note on a missing newline is at the side of its line", () => {
	const note = "\\ none";
	expect(shown(diff("-a", note, "+a", "+b"))).toEqual([
		["a", "a"],
		[" none", "b"],
	]);
	expect(shown(diff("-a", "+b", note))).toEqual([
		["a", "b"],
		[undefined, " none"],
	]);
	expect(shown(diff(" a", note))).toEqual([
		["a", "a"],
		[" none", " none"],
	]);
});

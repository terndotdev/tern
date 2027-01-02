import { ChangeSet } from "@codemirror/state";
import { expect, test } from "vitest";
import { linesOf, writtenWith } from "./line-ends";

/** `text` with `insert` in the place of what is from `from` to `to`, where a break counts as one. */
function edited(text: string, from: number, to: number, insert = "") {
	const { doc, ends } = linesOf(text);
	const changes = ChangeSet.of({ from, to, insert }, doc.length);
	return writtenWith(changes.apply(doc), {
		...ends,
		others: ends.others.map(changes),
	});
}

test("a file that nobody changed is written as it was", () => {
	for (const text of ["", "a", "a\nb\n", "a\r\nb\r\n", "a\rb", "\r\n\n\r\r\n"])
		expect(edited(text, 0, 0)).toBe(text);
});

test("a line keeps its end where its text changes", () => {
	const text = "ab\r\ncd\nef\n";
	expect(edited(text, 2, 2, "x")).toBe("abx\r\ncd\nef\n");
	expect(edited(text, 1, 2)).toBe("a\r\ncd\nef\n");
	expect(edited(text, 3, 3, "x")).toBe("ab\r\nxcd\nef\n");
	// It goes with the break between the two.
	expect(edited(text, 2, 3)).toBe("abcd\nef\n");
	expect(edited(text, 1, 4, "x")).toBe("axd\nef\n");
});

test("a new line ends as most do", () => {
	expect(edited("a\r\nb\r\nc\nd", 5, 5, "\n")).toBe("a\r\nb\r\nc\r\n\nd");
	expect(edited("a\nb\nc\r\nd", 0, 0, "\n")).toBe("\na\nb\nc\r\nd");
});

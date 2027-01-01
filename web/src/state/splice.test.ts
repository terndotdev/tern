import { expect, it } from "vitest";
import type { wire$Row as Row } from "./generated";
import { spliced } from "./splice";

const thread = (id: string, lines = 1): Row => ({
	kind: "thread",
	thread: id,
	grouped: true,
	working: false,
	lines,
});

it("keeps the object of a row that only moved, so it is not drawn again", () => {
	const [a, b, c] = [thread("a"), thread("b"), thread("c")];
	const rows: Row[] = [{ kind: "pinned" }, a, b, c];
	const taller = thread("c", 2);
	const next = spliced(rows, { start: 1, removed: 3, rows: [taller, 1, 2] });
	expect(next).toEqual([{ kind: "pinned" }, taller, a, b]);
	expect(next[2]).toBe(a);
	expect(next[3]).toBe(b);
	expect(spliced(next, { start: 2, removed: 1, rows: [] })).toEqual([
		{ kind: "pinned" },
		taller,
		b,
	]);
});

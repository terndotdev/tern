import { RangeSet, RangeValue, Text } from "@codemirror/state";

/** How one line ends, which lies over its break. */
class End extends RangeValue {
	// What is written right before or after the break is no part of it, and it goes with the break.
	override startSide = 1;
	override endSide = -1;
	constructor(readonly text: string) {
		super();
	}
	override eq(other: RangeValue) {
		return other instanceof End && other.text === this.text;
	}
}

/** The ends of a file's lines, each `\n`, `\r\n` or `\r`. The editor itself knows only breaks. */
export type Ends = {
	/** How most of them end, and so each new one. */
	most: string;
	/** Those that end otherwise. They move with the text. */
	others: RangeSet<End>;
};

/** The lines of `text`, and how each ends. */
export function linesOf(text: string): { doc: Text; ends: Ends } {
	if (!text.includes("\r"))
		return {
			doc: Text.of(text.split("\n")),
			ends: { most: "\n", others: RangeSet.empty },
		};
	const found = text.match(/\r\n?|\n/g) ?? [];
	const counts = new Map<string, number>();
	for (const end of found) counts.set(end, (counts.get(end) ?? 0) + 1);
	const [[most] = ["\n"]] = [...counts].sort(([, a], [, b]) => b - a);
	const lines = text.split(/\r\n?|\n/);
	let at = 0;
	const others = found.flatMap((end, line) => {
		at += lines[line]?.length ?? 0;
		const from = at++;
		return end === most ? [] : [new End(end).range(from, from + 1)];
	});
	return { doc: Text.of(lines), ends: { most, others: RangeSet.of(others) } };
}

/** The whole of `doc` as the file has it. */
export function writtenWith(doc: Text, { most, others }: Ends) {
	let text = "";
	let from = 0;
	others.between(0, doc.length, (at, _, end) => {
		text += doc.sliceString(from, at, most) + end.text;
		from = at + 1;
	});
	return text + doc.sliceString(from, doc.length, most);
}

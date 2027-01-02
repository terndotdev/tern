/** One line of a file's diff, as `tern_git::diff::Line` has it. */
export type DiffLine = {
	/** A `hunk` is its `@@` header, and `noNewline` git's note on how the line before ends. */
	kind: "hunk" | "context" | "added" | "removed" | "noNewline";
	/** Its number in the file before the change, counted from one. */
	old?: number;
	/** Its number in the file after the change. */
	new?: number;
	/** Without the `+`, `-` or space that git puts before it. */
	text: string;
};

/** A row of two columns: the file before the change at the left, and after it at the right. */
export type Pair = { left?: DiffLine; right?: DiffLine };

/** `lines` beside each other, with what was added at the height of what it took the place of. */
export function sideBySide(lines: DiffLine[]): Pair[] {
	const rows: Pair[] = [];
	let left: DiffLine[] = [];
	let right: DiffLine[] = [];
	function flush() {
		for (let row = 0; row < Math.max(left.length, right.length); row++)
			rows.push({ left: left[row], right: right[row] });
		left = [];
		right = [];
	}
	let before: DiffLine["kind"] = "context";
	for (const line of lines) {
		// The note is about the line before it, and so at its side.
		const side: DiffLine["kind"] =
			line.kind === "noNewline" ? before : line.kind;
		if (side === "removed") {
			// What is removed after something was added is another change.
			if (right.length > 0) flush();
			left.push(line);
		} else if (side === "added") {
			right.push(line);
		} else {
			flush();
			rows.push({ left: line, right: line });
		}
		before = side;
	}
	flush();
	return rows;
}

/** How many digits the longest line number has. */
export function digitsOf(lines: DiffLine[]) {
	let most = 1;
	for (const line of lines) most = Math.max(most, line.old ?? 0, line.new ?? 0);
	return String(most).length;
}

/**
 * How many cells the longest line takes, or a few more: a character that is not plain counts as
 * a wide one.
 */
export function widthOf(lines: DiffLine[]) {
	let most = 0;
	for (const { text } of lines) {
		// It cannot be longer than the longest so far.
		if (text.length * 4 <= most) continue;
		let cells = 0;
		for (let at = 0; at < text.length; at++) {
			const code = text.charCodeAt(at);
			cells += code === 9 ? 4 : code < 0x7f ? 1 : 2;
		}
		most = Math.max(most, cells);
	}
	return most;
}

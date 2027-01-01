import type { wire$Row as Row, wire$Splice as Splice } from "./generated";

/** The rows once `splice` is in. A row that only moved is the same object as before. */
export function spliced(rows: readonly Row[], splice: Splice): Row[] {
	const { start, removed } = splice;
	const put = splice.rows.map((row) =>
		typeof row === "number" ? rows[row] : row,
	);
	return [...rows.slice(0, start), ...put, ...rows.slice(start + removed)];
}

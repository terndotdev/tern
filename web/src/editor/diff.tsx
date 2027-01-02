import { Late } from "../controls/late";
import type { DiffLine } from "./diff-rows";
import type { EditorText } from "./text";

type Props = {
	/** The lines of one file's diff. Keep the same array while they are the same. */
	lines: DiffLine[];
	/** What the file is called, for a screen reader. */
	name: string;
	text: EditorText;
};

const load = () => import("./diff-table");

/**
 * What changed in a file, in all the room it is given: one line under the other, or the file
 * before and after beside each other where there is room for both.
 *
 * What draws it is a file of its own, which the browser gets when the first diff shows.
 */
export function Diff(props: Props) {
	return (
		<Late load={load} text={props.text}>
			{({ DiffTable }) => <DiffTable {...props} />}
		</Late>
	);
}

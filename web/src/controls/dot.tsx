import { cx } from "./classes";

const colors = {
	info: cx("bg-info"),
	success: cx("bg-success"),
	warning: cx("bg-warning"),
	danger: cx("bg-danger"),
};

/** The mark of a status, beside the words that say it. */
export function Dot({ color }: { color: keyof typeof colors }) {
	return (
		<span
			className={cx("size-[0.5rem] shrink-0 rounded-full", colors[color])}
		/>
	);
}

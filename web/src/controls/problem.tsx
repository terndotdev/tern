import { CircleAlert } from "lucide-react";
import type { ComponentProps } from "react";
import { cx } from "./classes";

/**
 * What went wrong. The mark has the color and the words stay in the text's, since the themes'
 * `danger` on the page is too faint to read in light. `className` only places it, and without
 * words it takes no room.
 */
export function Problem({
	children,
	className,
	...props
}: ComponentProps<"p">) {
	return (
		<p
			{...props}
			className={cx("flex gap-1.5 wrap-anywhere empty:hidden", className)}
		>
			{children && (
				<>
					<CircleAlert size={14} className="mt-[0.1875rem] text-danger" />
					<span>{children}</span>
				</>
			)}
		</p>
	);
}

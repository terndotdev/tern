import { CircleAlert } from "lucide-react";
import type { ComponentProps } from "react";
import { cx } from "./classes";

/**
 * What went wrong, in the desktop's color for it. `className` only places it, and without words it
 * takes no room.
 */
export function Problem({
	children,
	className,
	...props
}: ComponentProps<"p">) {
	return (
		<p
			{...props}
			className={cx(
				"flex gap-1.5 wrap-anywhere text-danger empty:hidden",
				className,
			)}
		>
			{children && (
				<>
					<CircleAlert size={14} className="mt-[0.1875rem]" />
					<span data-faint>{children}</span>
				</>
			)}
		</p>
	);
}

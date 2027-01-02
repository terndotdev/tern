import type { ComponentProps } from "react";
import { cx } from "./classes";

/**
 * A row or tab of a list that one is picked from. Its border keeps its room, so picking moves
 * no text.
 */
export const pickable = cx(
	"rounded-md border border-transparent hover:bg-sidebar-accent/50 picked:border-sidebar-border/70 picked:bg-sidebar-accent picked:text-sidebar-accent-foreground dark:picked:border-transparent",
);

/** A row of the sidebar. `indented` puts it under the name of its group. */
export function PickRow({
	picked,
	indented,
	...props
}: Omit<ComponentProps<"button">, "className"> & {
	picked: boolean;
	indented?: boolean;
}) {
	return (
		<button
			type="button"
			{...props}
			aria-current={picked ? "page" : undefined}
			className={cx(
				pickable,
				"flex min-h-[max(2.25rem,var(--spacing-row))] w-full items-center gap-2 py-[7px] pr-[9px] text-start",
				indented ? "pl-[35px]" : "pl-[9px]",
			)}
		/>
	);
}

/** The name over the rows of a shelf, such as the pinned ones. */
export const shelfName = cx(
	"flex min-h-[1.625rem] items-center gap-2.5 px-2.5 text-xs text-muted-foreground",
);

/** The name over the rows of a project. */
export const groupName = cx("flex min-h-[2rem] items-center gap-2.5 px-2.5");

/** How many rows are under a name. */
export function Count({ children }: { children: number }) {
	return (
		<span className="ml-auto text-xs font-normal text-muted-foreground">
			{children}
		</span>
	);
}

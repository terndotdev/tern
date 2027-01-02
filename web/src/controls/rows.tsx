import { cx } from "./classes";

/**
 * A row or tab of a list that one is picked from. Its border keeps its room, so picking moves
 * no text.
 */
export const pickable = cx(
	"rounded-md border border-transparent hover:bg-sidebar-accent/50 picked:border-sidebar-border/70 picked:bg-sidebar-accent picked:text-sidebar-accent-foreground dark:picked:border-transparent",
);

/** How many rows are under a name. */
export function Count({ children }: { children: number }) {
	return (
		<span className="ml-auto text-xs font-normal text-muted-foreground">
			{children}
		</span>
	);
}

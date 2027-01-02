/** Joins the class lists that apply. `npm run lint` sorts what it is given, as in `className`. */
export function cx(...lists: (string | false | undefined)[]) {
	return lists.filter(Boolean).join(" ");
}

/** What lies over the page: a menu, a dialog, a tooltip or a toast. */
export const surface = cx(
	"border border-border bg-popover text-popover-foreground shadow-popup",
);

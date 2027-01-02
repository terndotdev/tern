import type { ComponentProps } from "react";

/** What a view says in its middle while it has nothing else to show. */
export function Empty(props: Omit<ComponentProps<"p">, "className">) {
	return (
		<div className="grid min-h-0 flex-1 place-items-center p-6 text-center text-muted-foreground">
			<p {...props} />
		</div>
	);
}

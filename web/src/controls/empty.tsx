import type { LucideIcon } from "lucide-react";
import type { ComponentProps } from "react";

/**
 * What a view says in its middle while it has nothing else to show. With an `icon` it asks for
 * something, as the desktop's `empty_state` does.
 */
export function Empty({
	icon: Icon,
	...props
}: Omit<ComponentProps<"p">, "className"> & { icon?: LucideIcon }) {
	return (
		<div className="grid min-h-0 flex-1 place-content-center justify-items-center gap-2 p-6 text-center text-muted-foreground">
			{Icon && (
				<span className="grid size-10 place-items-center rounded-lg bg-muted">
					<Icon size={20} />
				</span>
			)}
			<p
				{...props}
				className={Icon && "leading-[1.618] font-medium text-foreground"}
			/>
		</div>
	);
}

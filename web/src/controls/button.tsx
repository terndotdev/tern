import { Tooltip } from "@base-ui/react/tooltip";
import type { LucideIcon } from "lucide-react";
import type { ComponentProps } from "react";

/** `primary` is for a screen's one main action, and `danger` for the confirm of a deletion. */
type Look = "primary" | "outline" | "ghost" | "danger";

export function buttonClass(look: Look) {
	return `button ${look}`;
}

export function Button({
	look = "outline",
	...props
}: Omit<ComponentProps<"button">, "className"> & { look?: Look }) {
	return <button type="button" {...props} className={buttonClass(look)} />;
}

/** A button that shows only an icon. `label` names it, in its tooltip and to a screen reader. */
export function IconButton({
	icon: Icon,
	label,
	size = 16,
	className,
	...props
}: ComponentProps<"button"> & {
	icon: LucideIcon;
	label: string;
	size?: number;
}) {
	return (
		<Tooltip.Root>
			{/* The trigger's own `disabled` turns off the tooltip alone, so the button takes it. */}
			<Tooltip.Trigger
				render={
					<button
						type="button"
						{...props}
						aria-label={label}
						className={["icon-button", className].filter(Boolean).join(" ")}
					/>
				}
			>
				<Icon size={size} />
			</Tooltip.Trigger>
			<TooltipPopup>{label}</TooltipPopup>
		</Tooltip.Root>
	);
}

function TooltipPopup({ children }: { children: string }) {
	return (
		<Tooltip.Portal>
			<Tooltip.Positioner className="positioner" sideOffset={6}>
				<Tooltip.Popup className="tooltip">{children}</Tooltip.Popup>
			</Tooltip.Positioner>
		</Tooltip.Portal>
	);
}

/**
 * Times every tooltip under it as `docs/ui.md` says: after 500 ms, and at once for a button
 * reached within 300 ms of another's.
 */
export function Tooltips({ children }: { children: React.ReactNode }) {
	return (
		<Tooltip.Provider delay={500} timeout={300}>
			{children}
		</Tooltip.Provider>
	);
}

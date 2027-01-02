import { Tooltip } from "@base-ui/react/tooltip";
import type { LucideIcon } from "lucide-react";
import type { ComponentProps } from "react";
import { cx, surface } from "./classes";

/** `primary` is for a screen's one main action, and `danger` for the confirm of a deletion. */
const looks = {
	primary: cx(
		"border-transparent bg-primary text-primary-foreground enabled:hover:bg-primary-hover",
	),
	outline: cx(
		"border-input-border enabled:hover:bg-accent enabled:hover:text-accent-foreground",
	),
	ghost: cx(
		"border-transparent text-muted-foreground enabled:hover:bg-accent enabled:hover:text-accent-foreground",
	),
	danger: cx(
		"border-transparent bg-danger text-danger-foreground enabled:hover:bg-danger-hover",
	),
};

/** For a button that Base UI makes. Anything else takes a [Button]. */
export function buttonClass(look: keyof typeof looks, small = false) {
	return cx(
		"inline-flex items-center justify-center rounded-lg border font-medium",
		small
			? "min-h-[max(1.5rem,var(--spacing-button)-0.5rem)] px-[7px] text-xs"
			: // With the edge, the 10px of the desktop.
				"min-h-button px-[calc(0.625rem-1px)]",
		looks[look],
	);
}

export function Button({
	look = "outline",
	small,
	...props
}: Omit<ComponentProps<"button">, "className"> & {
	look?: keyof typeof looks;
	/** For a line of small words. */
	small?: boolean;
}) {
	return (
		<button type="button" {...props} className={buttonClass(look, small)} />
	);
}

/**
 * `small` is the desktop's usual one, as in the top bar, and grows for a finger. `bare` is for one
 * in a field. `floating` lies over what scrolls, and `primary` is the main action where words have
 * no room.
 */
const iconLooks = {
	plain: cx(
		"size-icon-button rounded-lg enabled:hover:bg-accent data-popup-open:bg-accent",
	),
	small: cx(
		"size-[1.5rem] rounded-lg enabled:hover:bg-accent data-popup-open:bg-accent touch:size-icon-button *:[svg]:size-3.5 touch:*:[svg]:size-4",
	),
	bare: cx("size-[1.5rem] rounded-lg touch:size-icon-button"),
	floating: cx(
		"size-icon-button rounded-full border border-border bg-background enabled:hover:bg-accent data-popup-open:bg-accent",
	),
	primary: cx(
		"size-[max(2rem,0.82*var(--spacing-icon-button))] rounded-full bg-primary text-primary-foreground enabled:hover:bg-primary-hover disabled:bg-muted-foreground/60 disabled:text-background disabled:opacity-100",
	),
};

/** For a button that Base UI makes. Anything else takes an [IconButton]. */
export function iconButtonClass(look: keyof typeof iconLooks) {
	return cx("inline-grid shrink-0 place-items-center", iconLooks[look]);
}

/**
 * A button that shows only an icon. `label` names it, in its tooltip and to a screen reader, and
 * `className` only places it.
 */
export function IconButton({
	icon: Icon,
	label,
	size = 16,
	look = "plain",
	className,
	...props
}: ComponentProps<"button"> & {
	icon: LucideIcon;
	label: string;
	size?: number;
	look?: keyof typeof iconLooks;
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
						className={cx(iconButtonClass(look), className)}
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
			<Tooltip.Positioner className="z-10" sideOffset={6}>
				<Tooltip.Popup
					className={cx(surface, "rounded-md px-[0.5rem] py-[0.25rem] text-xs")}
				>
					{children}
				</Tooltip.Popup>
			</Tooltip.Positioner>
		</Tooltip.Portal>
	);
}

/**
 * Plain words that act, beside others in a line. `strong` is the one most take. A finger needs
 * more than the words themselves, so it gets a button.
 */
export function InlineAction({
	strong = false,
	...props
}: Omit<ComponentProps<"button">, "className"> & { strong?: boolean }) {
	return (
		<button
			type="button"
			{...props}
			className={cx(
				"font-medium enabled:hover:text-foreground enabled:hover:underline enabled:data-popup-open:text-foreground touch:min-h-button touch:rounded-lg touch:border touch:border-input-border touch:px-[1rem] touch:text-sm",
				strong ? "text-foreground" : "text-muted-foreground",
			)}
		/>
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

import type { ReactNode } from "react";
import { Button } from "./controls/button";
import { cx } from "./controls/classes";
import { Dot } from "./controls/dot";
import type { messages } from "./status";

const dots = {
	connected: "success",
	connecting: "warning",
	down: "danger",
} as const;

/**
 * How the connection is, with its dot, and `retry` where trying again can help. `className` only
 * places it.
 */
export function Connection({
	className,
	status,
	link,
	retry,
	text,
}: {
	className?: string;
	status: string;
	link: keyof typeof dots;
	retry?: () => void;
	text: typeof messages.en;
}) {
	return (
		<div
			className={cx(
				"flex min-h-[1.5rem] items-center gap-1.5 text-xs text-muted-foreground",
				className,
			)}
		>
			<p role="status" className="flex flex-1 items-center gap-1.5">
				{status}
				<Dot color={dots[link]} />
			</p>
			{retry && (
				<Button small look="ghost" onClick={retry}>
					{text.retry}
				</Button>
			)}
		</div>
	);
}

/**
 * The sidebar: a `notice` over all, the search, a `note` about what it lists, the list, and
 * how the connection is under it.
 */
export function Sidebar({
	notice,
	search,
	note,
	children,
	connection,
}: {
	notice: ReactNode;
	search: ReactNode;
	note: string | null;
	children: ReactNode;
	connection: ReactNode;
}) {
	return (
		<>
			{notice}
			<div className="shrink-0 px-2 pt-2 pb-1">{search}</div>
			{note && (
				<p role="status" className="px-2 py-1 text-xs text-muted-foreground">
					{note}
				</p>
			)}
			{children}
			<footer className="shrink-0 border-t border-sidebar-border pt-1 pr-2 pb-[calc(4px+var(--spacing-safe-bottom))] pl-[18px]">
				{connection}
			</footer>
		</>
	);
}

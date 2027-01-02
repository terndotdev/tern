import {
	ChevronDown,
	ChevronRight,
	GitBranch,
	GitPullRequest,
	Laptop,
	Pin,
} from "lucide-react";
import { type CSSProperties, memo, useSyncExternalStore } from "react";
import { type ListRange, Virtuoso } from "react-virtuoso";
import { cx } from "../controls/classes";
import { pickable } from "../controls/rows";
import type { Card, Desk, Row, Words } from "./desk";
import type { wire$Item as Item } from "./generated";
import { AgentMark, ProjectBadge, ThreadStatus } from "./marks";

/** Rows past the edges that have their cards too, so that scrolling finds them there. */
const ahead = 15;

function nameOf(row: Row) {
	switch (row.kind) {
		case "pinned":
		case "found":
			return row.kind;
		case "shelf":
			return `shelf ${row.shelf}`;
		case "group":
			return `group ${row.group}`;
		case "thread":
			return `thread ${row.thread}`;
	}
}

/** What of a line gives way where it has no room for all, and what takes the room left. */
const gives = cx("min-w-0");
const fills = cx("min-w-0 flex-1");
const room: Partial<Record<Item["kind"], string>> = {
	title: fills,
	spacer: fills,
	projectName: gives,
	environment: gives,
	branch: gives,
	pullRequests: cx("shrink-0 gap-0.5"),
};

function Piece({
	item,
	card,
	working,
	text,
}: {
	item: Item;
	card: Card;
	working: boolean;
	text: Words;
}) {
	switch (item.kind) {
		case "title":
			return (
				<span
					className={cx(
						"truncate text-sm text-sidebar-foreground",
						working ? "font-semibold" : "font-medium",
					)}
				>
					{card.title}
				</span>
			);
		case "projectIcon":
			return (
				<>
					<ProjectBadge badge={item.badge} />
					{item.pin && <Pinned text={text} />}
				</>
			);
		case "projectName":
			return <span className="truncate">{item.name}</span>;
		case "environment":
			return (
				<>
					<Laptop size={12} />
					<span className="truncate">{item.name}</span>
				</>
			);
		case "branch":
			return (
				<>
					<GitBranch size={12} />
					<span className="truncate">{item.name}</span>
				</>
			);
		case "pullRequests":
			return (
				<>
					<GitPullRequest size={12} />
					<span>{item.label}</span>
				</>
			);
		case "agent":
			return <AgentMark mark={item.mark} />;
		case "status":
			return <ThreadStatus said={item.said} />;
		case "ago":
			return <span>{item.words}</span>;
		case "spacer":
			return null;
	}
}

function Pinned({ text }: { text: Words }) {
	return <Pin size={12} role="img" aria-label={text.pinned} />;
}

type Shown = {
	desk: Desk;
	text: Words;
	/** While the user searches, matches always show, so no shelf folds. */
	searching: boolean;
	/** The user picked the thread on this row. */
	picked: () => void;
};

/** That of `card_height` in crates/sidebar-view/src/card.rs, whose lines grow with the text. */
const cardHeight = cx("h-[calc(14px+var(--lines)*(1.25rem+2px))]");

function ThreadCard({
	row,
	desk,
	text,
	picked,
}: Omit<Shown, "searching"> & { row: Extract<Row, { kind: "thread" }> }) {
	const { thread } = row;
	const card = useSyncExternalStore(desk.subscribe, () => desk.card(thread));
	// Its height is known before its card is here.
	const style = { "--lines": row.lines } as CSSProperties;
	if (!card) return <div className={cardHeight} style={style} />;
	return (
		<button
			type="button"
			className={cx(
				pickable,
				cardHeight,
				"grid w-full content-center gap-0.5 pr-[9px] text-start text-xs",
				row.grouped ? "pl-[35px]" : "pl-[9px]",
			)}
			data-thread={thread}
			aria-current={card.selected ? "page" : undefined}
			style={style}
			onClick={() => {
				desk.ask({ kind: "open", thread });
				picked();
			}}
		>
			{card.lines.map((line, at) => (
				<span
					className="flex h-[1.25rem] min-w-0 items-center gap-1.5 whitespace-nowrap text-muted-foreground"
					// biome-ignore lint/suspicious/noArrayIndexKey: a card's lines keep their order
					key={at}
				>
					{line.pin && <Pinned text={text} />}
					{line.items.map((item, place) => (
						<span
							// biome-ignore lint/suspicious/noArrayIndexKey: as its items do
							key={place}
							className={cx(
								"inline-flex items-center gap-1",
								room[item.kind] ?? "shrink-0",
							)}
						>
							<Piece
								item={item}
								card={card}
								working={row.working}
								text={text}
							/>
						</span>
					))}
				</span>
			))}
		</button>
	);
}

/** The name of a shelf. One that folds what is under it is as high as a finger needs. */
const shelfName = cx(
	"flex w-full items-center gap-2 px-2 text-start text-xs font-medium text-sidebar-foreground/70",
);
const groupName = cx(
	"flex min-h-[max(2rem,var(--spacing-row))] w-full items-center gap-2.5 px-[9px] text-start font-medium text-sidebar-foreground/90",
);

/** How many threads are under a name. */
function Count({ children }: { children: number }) {
	return (
		<span className="ml-auto text-xs font-normal text-muted-foreground">
			{children}
		</span>
	);
}

// The state hands a row on as the same object while nothing in it changed.
const RowView = memo(function RowView({ row, ...shown }: Shown & { row: Row }) {
	const { desk, text, searching } = shown;
	switch (row.kind) {
		case "pinned":
			return (
				<h2 className={cx(shelfName, "min-h-[1.625rem]")}>{text.pinned}</h2>
			);
		case "found":
			return (
				<h2 className={cx(shelfName, "min-h-[1.625rem]")}>{text.inMessages}</h2>
			);
		case "shelf":
			if (searching)
				return (
					<h2 className={cx(shelfName, "min-h-[1.625rem]")}>
						{text[row.shelf]}
						<Count>{row.count}</Count>
					</h2>
				);
			return (
				<h2>
					<button
						type="button"
						className={cx(
							shelfName,
							"min-h-[max(1.625rem,var(--spacing-row)-0.125rem)]",
						)}
						aria-expanded={row.open}
						onClick={() => desk.ask({ kind: "unfold", shelf: row.shelf })}
					>
						{text[row.shelf]}
						<Count>{row.count}</Count>
						<Fold open={row.open} />
					</button>
				</h2>
			);
		case "group":
			return (
				<h2>
					<button
						type="button"
						className={cx(pickable, groupName)}
						aria-expanded={row.open}
						onClick={() => desk.ask({ kind: "fold", group: row.group })}
					>
						<ProjectBadge badge={row.badge} />
						<span className="truncate">{row.title}</span>
						<Count>{row.count}</Count>
						<Fold open={row.open} />
					</button>
				</h2>
			);
		case "thread":
			return <ThreadCard row={row} {...shown} />;
	}
});

function Fold({ open }: { open: boolean }) {
	const Icon = open ? ChevronDown : ChevronRight;
	return <Icon size={12} className="text-muted-foreground" />;
}

/** The desktop's thread list. It draws the rows in sight, as the desktop does. */
export function ThreadList({
	rows,
	...shown
}: Shown & { rows: readonly Row[] }) {
	const { desk } = shown;
	const sees = ({ startIndex, endIndex }: ListRange) =>
		desk.ask({
			kind: "sight",
			start: Math.max(0, startIndex - ahead),
			end: endIndex + 1 + ahead,
		});
	return (
		<Virtuoso
			className="flex-1 overscroll-contain -outline-offset-2"
			data={rows}
			rangeChanged={sees}
			computeItemKey={(_, row) => nameOf(row)}
			itemContent={(_, row) => (
				// What is between rows is padding, as the list measures a row without its margins. A
				// heading stands 4px lower than its row, since the desktop's list leaves those out.
				<div className="px-2 *:[h2]:relative *:[h2]:top-1">
					<RowView row={row} {...shown} />
				</div>
			)}
		/>
	);
}

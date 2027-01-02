import { Pin } from "lucide-react";
import { type CSSProperties, memo, useSyncExternalStore } from "react";
import { type ListRange, Virtuoso } from "react-virtuoso";
import { cx } from "../controls/classes";
import { Count, groupName, pickable, shelfName } from "../controls/rows";
import type { Desk } from "./desk";
import type {
	wire$Badge as Badge,
	wire$Card as Card,
	wire$Item as Item,
	wire$Row as Row,
	wire$Status as Status,
} from "./generated";
import type { Words } from "./words";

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

const badgeClass = cx(
	"size-4 shrink-0 rounded-sm bg-current/14 text-center font-mono text-[8.25px] leading-4 font-bold",
);

function ProjectBadge({ badge }: { badge: Badge }) {
	if (badge.kind === "noProject") return <span className={badgeClass}>–</span>;
	const color = `light-dark(${badge.light}, ${badge.dark})`;
	return (
		<span className={badgeClass} style={{ color }}>
			{badge.text}
		</span>
	);
}

const statusColors: Partial<Record<Status, string>> = {
	working: cx("text-info"),
	settingUp: cx("text-info"),
	input: cx("text-info"),
	approval: cx("text-warning"),
	limited: cx("text-warning"),
	failed: cx("text-danger"),
	done: cx("text-success"),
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
						"flex-1 truncate text-sm text-foreground",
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
		case "environment":
			return <span className="truncate">{item.name}</span>;
		case "branch":
			return <span className="truncate">{text.branch(item.branch)}</span>;
		case "pullRequests":
			return <span>{item.label}</span>;
		case "agent":
			return <span>{item.driver}</span>;
		case "status":
			return (
				<span className={statusColors[item.status]}>
					{text.status[item.status]}
					{item.elapsed && ` ${text.elapsed(item.elapsed)}`}
				</span>
			);
		case "ago":
			return <span>{text.ago(item.ago)}</span>;
		case "spacer":
			return <span className="flex-1" />;
	}
}

function Pinned({ text }: { text: Words }) {
	return <Pin size={12} role="img" aria-label={text.pinned} />;
}

type Shown = { desk: Desk; text: Words };

function ThreadCard({
	row,
	desk,
	text,
}: Shown & { row: Extract<Row, { kind: "thread" }> }) {
	const { thread } = row;
	const card = useSyncExternalStore(desk.subscribe, () => desk.card(thread));
	return (
		<div
			className={cx(
				pickable,
				"flex h-[calc(16px+var(--lines)*22px)] gap-2 py-2 pr-[9px] text-xs text-muted-foreground",
				row.grouped ? "pl-[35px]" : "pl-[9px]",
			)}
			data-thread={thread}
			aria-current={card?.selected ? "page" : undefined}
			// Its height is known before its card is here.
			style={{ "--lines": row.lines } as CSSProperties}
		>
			{card && (
				<>
					<button
						type="button"
						className="grid min-w-0 flex-1 gap-0.5 text-start"
						onClick={() => desk.ask({ kind: "open", thread })}
					>
						{card.lines.map((line, index) => (
							<span
								className="flex h-5 min-w-0 items-center gap-1.5 whitespace-nowrap"
								// biome-ignore lint/suspicious/noArrayIndexKey: a card's lines keep their order
								key={index}
							>
								{line.pin && <Pinned text={text} />}
								{line.items.map((item, place) => (
									<Piece
										// biome-ignore lint/suspicious/noArrayIndexKey: as its items do
										key={place}
										item={item}
										card={card}
										working={row.working}
										text={text}
									/>
								))}
							</span>
						))}
					</button>
					<span className="grid">
						<button
							type="button"
							onClick={() =>
								desk.ask({ kind: card.pinned ? "unpin" : "pin", thread })
							}
						>
							{card.pinned ? text.unpin : text.pin}
						</button>
						<button
							type="button"
							onClick={() =>
								desk.ask({ kind: card.settled ? "unsettle" : "settle", thread })
							}
						>
							{card.settled ? text.unsettle : text.settle}
						</button>
					</span>
				</>
			)}
		</div>
	);
}

// The state hands a row on as the same object while nothing in it changed.
const RowView = memo(function RowView({
	row,
	desk,
	text,
}: Shown & { row: Row }) {
	switch (row.kind) {
		case "pinned":
		case "found":
			return <h2 className={shelfName}>{text[row.kind]}</h2>;
		case "shelf":
			return (
				<button
					type="button"
					className={cx(shelfName, "w-full")}
					aria-expanded={row.open}
					onClick={() => desk.ask({ kind: "unfold", shelf: row.shelf })}
				>
					{text[row.shelf]}
					<Count>{row.count}</Count>
				</button>
			);
		case "group":
			return (
				<button
					type="button"
					className={cx(groupName, "w-full")}
					aria-expanded={row.open}
					onClick={() => desk.ask({ kind: "fold", group: row.group })}
				>
					<ProjectBadge badge={row.badge} />
					<span className="truncate">{row.title}</span>
					<Count>{row.count}</Count>
				</button>
			);
		case "thread":
			return <ThreadCard row={row} desk={desk} text={text} />;
	}
});

/** The desktop's thread list. It draws the rows in sight, as the desktop does. */
export function ThreadList({ desk, text }: Shown) {
	const rows = useSyncExternalStore(desk.subscribe, desk.rows);
	const sees = ({ startIndex, endIndex }: ListRange) =>
		desk.ask({
			kind: "sight",
			start: Math.max(0, startIndex - ahead),
			end: endIndex + 1 + ahead,
		});
	return (
		<Virtuoso
			useWindowScroll
			data={rows}
			rangeChanged={sees}
			computeItemKey={(_, row) => nameOf(row)}
			itemContent={(_, row) => <RowView row={row} desk={desk} text={text} />}
		/>
	);
}

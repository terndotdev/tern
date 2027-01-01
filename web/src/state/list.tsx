import { Pin } from "lucide-react";
import { type CSSProperties, memo, useSyncExternalStore } from "react";
import { type ListRange, Virtuoso } from "react-virtuoso";
import type { Desk } from "./desk";
import type {
	wire$Badge as Badge,
	wire$Card as Card,
	wire$Item as Item,
	wire$Row as Row,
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

function ProjectBadge({ badge }: { badge: Badge }) {
	if (badge.kind === "noProject") return <span className="badge">–</span>;
	const color = `light-dark(${badge.light}, ${badge.dark})`;
	return (
		<span className="badge" style={{ color }}>
			{badge.text}
		</span>
	);
}

function Piece({ item, card, text }: { item: Item; card: Card; text: Words }) {
	switch (item.kind) {
		case "title":
			return <span className="thread-title">{card.title}</span>;
		case "projectIcon":
			return (
				<>
					<ProjectBadge badge={item.badge} />
					{item.pin && <Pinned text={text} />}
				</>
			);
		case "projectName":
		case "environment":
			return <span className="detail">{item.name}</span>;
		case "branch":
			return <span className="detail">{text.branch(item.branch)}</span>;
		case "pullRequests":
			return <span>{item.label}</span>;
		case "agent":
			return <span>{item.driver}</span>;
		case "status":
			return (
				<span className={`status ${item.status}`}>
					{text.status[item.status]}
					{item.elapsed && ` ${text.elapsed(item.elapsed)}`}
				</span>
			);
		case "ago":
			return <span>{text.ago(item.ago)}</span>;
		case "spacer":
			return <span className="spacer" />;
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
			className="pickable card"
			data-thread={thread}
			data-grouped={row.grouped}
			data-working={row.working}
			aria-current={card?.selected ? "page" : undefined}
			// Its height is known before its card is here.
			style={{ "--lines": row.lines } as CSSProperties}
		>
			{card && (
				<>
					<button
						type="button"
						className="lines"
						onClick={() => desk.ask({ kind: "open", thread })}
					>
						{card.lines.map((line, index) => (
							// biome-ignore lint/suspicious/noArrayIndexKey: a card's lines keep their order
							<span className="line" key={index}>
								{line.pin && <Pinned text={text} />}
								{line.items.map((item, place) => (
									// biome-ignore lint/suspicious/noArrayIndexKey: as its items do
									<Piece key={place} item={item} card={card} text={text} />
								))}
							</span>
						))}
					</button>
					<span className="actions">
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
			return <h2 className="shelf-name">{text[row.kind]}</h2>;
		case "shelf":
			return (
				<button
					type="button"
					className="shelf-name"
					aria-expanded={row.open}
					onClick={() => desk.ask({ kind: "unfold", shelf: row.shelf })}
				>
					{text[row.shelf]}
					<span className="count">{row.count}</span>
				</button>
			);
		case "group":
			return (
				<button
					type="button"
					className="project-name"
					aria-expanded={row.open}
					onClick={() => desk.ask({ kind: "fold", group: row.group })}
				>
					<ProjectBadge badge={row.badge} />
					<span>{row.title}</span>
					<span className="count">{row.count}</span>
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

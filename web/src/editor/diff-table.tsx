import {
	type RefObject,
	useEffect,
	useEffectEvent,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { type TableComponents, TableVirtuoso } from "react-virtuoso";
import { cx } from "../controls/classes";
import { useLayout } from "../layout";
import {
	type DiffLine,
	digitsOf,
	type Pair,
	sideBySide,
	widthOf,
} from "./diff-rows";
import type { EditorText } from "./text";

/** From how many rem on both files have room beside each other, as `wide` in `layout.ts`. */
const wideEnough = 64;

/**
 * Up to how many rows all are on the page, so that the browser finds and selects in the whole. More
 * would hold up a phone, and then only those in sight are.
 */
const atOnce = 1_000;

/** One line, or what is beside each other. */
type Row = DiffLine | Pair;
type Side = "left" | "right";

/** The desktop's colors for what happened to a line. */
const fills = {
	hunk: cx("bg-muted text-muted-foreground"),
	context: undefined,
	added: cx("bg-success/14"),
	removed: cx("bg-danger/14"),
	noNewline: cx("text-muted-foreground"),
};

const components: TableComponents<Row, { rows: number; least?: string }> = {
	Table: ({ context, style, ...props }) => (
		<table
			{...props}
			// With the row of the headings.
			aria-rowcount={context.rows + 1}
			className="w-full table-fixed border-collapse font-mono text-xs leading-[1.25rem]"
			style={{ ...style, minWidth: context.least }}
		/>
	),
	TableRow: ({ context: _, item: __, ...props }) => (
		<tr {...props} aria-rowindex={props["data-index"] + 2} />
	),
};

/** The lines of a file's diff. Only `diff.tsx` loads this module, and only once a diff shows. */
export function DiffTable({
	lines,
	name,
	text,
}: {
	lines: DiffLine[];
	name: string;
	text: EditorText;
}) {
	const host = useRef<HTMLDivElement>(null);
	/** The row that was on top as the columns became two or one. */
	const top = useRef(0);
	const split = useWide(host, () => {
		const view = host.current?.firstElementChild?.getBoundingClientRect();
		if (!view) return;
		const on = document.elementFromPoint(view.left + 1, view.top + 2);
		top.current = Number(on?.closest("tr")?.dataset.index ?? 0);
	});
	// A phone would have to scroll sideways to the end of nearly each line.
	const wrap = useLayout() === "phone" || split;
	/** The file that the pointer selects in. Only its lines are copied, and not those beside. */
	const [side, setSide] = useState<Side>("right");
	const rows = useMemo<Row[]>(
		() => (split ? sideBySide(lines) : lines),
		[lines, split],
	);
	const digits = useMemo(() => digitsOf(lines), [lines]);
	const longest = useMemo(() => widthOf(lines), [lines]);
	// The line on top stays there where the columns become two or one.
	// biome-ignore lint/correctness/useExhaustiveDependencies: only for the table that starts then
	const start = useMemo(() => {
		if (!top.current) return 0;
		const was = (split ? lines : sideBySide(lines))[top.current];
		const line = was && ("kind" in was ? was : (was.left ?? was.right));
		return Math.max(
			0,
			rows.findIndex((row) => has(row, line)),
		);
	}, [split, name]);
	// Another file starts at its top.
	// biome-ignore lint/correctness/useExhaustiveDependencies: once it has started
	useEffect(() => {
		top.current = 0;
	}, [split, name]);

	const number = `calc(${digits}ch + 12px)`;
	const headings = (
		<>
			<Heading width="12px">{text.change}</Heading>
			<Heading>{text.code}</Heading>
		</>
	);
	return (
		<div
			ref={host}
			data-side={side}
			className="group size-full min-h-0 min-w-0 bg-background"
		>
			<TableVirtuoso
				key={`${split} ${name}`}
				role="region"
				aria-label={name}
				className="-outline-offset-2"
				data={rows}
				context={{
					rows: rows.length,
					// Lines that do not wrap scroll sideways together, by the longest one.
					least: wrap
						? undefined
						: `calc(${2 * digits + longest}ch + ${2 * 12 + 12 + 12}px)`,
				}}
				components={components}
				defaultItemHeight={20}
				initialTopMostItemIndex={start}
				increaseViewportBy={rows.length <= atOnce ? 1_000_000 : 400}
				onPointerDown={({ target, button }) => {
					const cell = target instanceof Element ? target.closest("td") : null;
					const next = cell?.dataset.side;
					// Another button opens the menu that copies what is selected.
					if (button !== 0 || (next !== "left" && next !== "right")) return;
					if (next === side) return;
					// The browser would take a press beside what is selected for the start of dragging it.
					getSelection()?.removeAllRanges();
					setSide(next);
				}}
				fixedHeaderContent={() => (
					<tr aria-rowindex={1}>
						<Heading width={number}>{text.oldLine}</Heading>
						{split && headings}
						<Heading width={number}>{text.newLine}</Heading>
						{headings}
					</tr>
				)}
				itemContent={(_, row) => {
					const shared = { text, wrap };
					if ("kind" in row)
						return (
							<Cells {...shared} line={row} numbers={[row.old, row.new]} />
						);
					const { left, right } = row;
					if (left?.kind === "hunk")
						return (
							<Cells {...shared} line={left} numbers={[undefined]} span={4} />
						);
					return (
						<>
							<Cells
								{...shared}
								line={left}
								numbers={[left?.old]}
								side="left"
							/>
							<Cells
								{...shared}
								line={right}
								numbers={[right?.new]}
								side="right"
							/>
						</>
					);
				}}
			/>
		</div>
	);
}

const has = (row: Row, line: DiffLine | undefined) =>
	line !== undefined &&
	("kind" in row ? row === line : row.left === line || row.right === line);

/** Names a column for a screen reader. Who sees them knows the numbers and signs by themselves. */
function Heading({ width, children }: { width?: string; children: string }) {
	return (
		<th scope="col" className="relative p-0" style={{ width }}>
			<span className="sr-only">{children}</span>
		</th>
	);
}

/** A line with its numbers and its sign. Without one it is the gap beside a line of the other file. */
function Cells({
	line,
	numbers,
	text,
	wrap,
	span,
	side,
}: {
	line: DiffLine | undefined;
	numbers: (number | undefined)[];
	text: EditorText;
	wrap: boolean;
	/** How many columns the line goes over. */
	span?: number;
	side?: Side;
}) {
	const fill = line ? fills[line.kind] : cx("bg-muted");
	const sign = line && signs[line.kind];
	return (
		<>
			{numbers.map((number, at) => (
				<td
					// biome-ignore lint/suspicious/noArrayIndexKey: the one before and the one after
					key={at}
					className={cx(
						"pr-2 text-right align-top select-none",
						fill,
						// The desktop's fainter color has too little contrast on green and red.
						!sign && "text-muted-foreground",
					)}
				>
					{number}
				</td>
			))}
			<td className={cx("relative align-top select-none", fill)}>
				{sign && (
					<>
						<span aria-hidden>{sign.shown}</span>
						<span className="sr-only">{text[sign.said]}</span>
					</>
				)}
			</td>
			<td
				colSpan={span}
				data-side={side}
				className={cx(
					"pr-3 align-top [tab-size:4]",
					wrap ? "wrap-anywhere whitespace-pre-wrap" : "whitespace-pre",
					// A selection never takes the numbers and the sign.
					side === "left" && "group-data-[side=right]:select-none",
					side === "right" && "group-data-[side=left]:select-none",
					fill,
				)}
			>
				{line?.text}
			</td>
		</>
	);
}

const signs: Partial<
	Record<DiffLine["kind"], { shown: string; said: "added" | "removed" }>
> = {
	added: { shown: "+", said: "added" },
	removed: { shown: "-", said: "removed" },
};

/** Whether `host` has room for two columns, as it is now. Calls `turn` right before that changes. */
function useWide(host: RefObject<HTMLElement | null>, turn: () => void) {
	const [wide, setWide] = useState(false);
	const turns = useEffectEvent(turn);
	useLayoutEffect(() => {
		const element = host.current;
		if (!element) return;
		let was = false;
		function measure() {
			if (!element?.clientWidth) return;
			const rem = Number.parseFloat(
				getComputedStyle(document.documentElement).fontSize,
			);
			const is = element.clientWidth >= wideEnough * rem;
			if (is === was) return;
			turns();
			was = is;
			setWide(is);
		}
		// Before the first picture, which would show the other one else.
		measure();
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		return () => observer.disconnect();
	}, [host]);
	return wide;
}

import { Check, Folder, LoaderCircle } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "./controls/button";
import { cx } from "./controls/classes";
import { Dot } from "./controls/dot";
import { Count, groupName, PickRow, shelfName } from "./controls/rows";
import type { shell$ThreadShell } from "./protocol/generated";
import { activity, isUnread, type ShellRows } from "./shell";
import type { messages } from "./status";

type Text = typeof messages.en;

const asking = ["approval", "needsInput", "failed"];

/**
 * How a thread is doing. The color is the mark's alone, since the themes' status colors are
 * too faint for small words in light.
 */
export function ThreadState({
	thread,
	text,
	className,
}: {
	thread: shell$ThreadShell;
	text: Text;
	className?: string;
}) {
	const state = activity(thread);
	const unread = isUnread(thread);
	const standsOut = unread || asking.includes(state);
	return (
		<span
			className={cx(
				"inline-flex shrink-0 items-center gap-[5px] text-xs",
				standsOut ? "text-foreground" : "text-muted-foreground",
				className,
			)}
		>
			{state === "running" ? (
				<LoaderCircle
					size={12}
					className="text-info motion-safe:animate-spin"
				/>
			) : unread && state === "done" ? (
				<Check size={12} className="text-success" />
			) : (
				standsOut && (
					<Dot
						color={
							state === "approval"
								? "warning"
								: state === "failed"
									? "danger"
									: "info"
						}
					/>
				)
			)}
			{unread && <span className="sr-only">{text.unread}</span>}
			{text[state]}
		</span>
	);
}

type Pick = { selected?: string; open: (thread: string) => void; text: Text };

function Nothing({
	indented,
	children,
}: {
	indented?: boolean;
	children: string;
}) {
	return (
		<p
			className={cx(
				"pt-1 pr-2.5 pb-2 text-muted-foreground",
				indented ? "pl-9" : "pl-2.5",
			)}
		>
			{children}
		</p>
	);
}

function Rows({
	threads,
	selected,
	open,
	text,
	indented,
}: Pick & { threads: shell$ThreadShell[]; indented?: boolean }) {
	if (!threads.length)
		return <Nothing indented={indented}>{text.noThreads}</Nothing>;
	return (
		<ul className="space-y-0.5">
			{threads.map((thread) => (
				<li key={thread.id}>
					<PickRow
						picked={thread.id === selected}
						indented={indented}
						data-thread={thread.id}
						onClick={() => open(thread.id)}
					>
						<span className="flex-1 truncate font-medium">{thread.title}</span>
						<ThreadState thread={thread} text={text} />
					</PickRow>
				</li>
			))}
		</ul>
	);
}

const section = cx("[section+&]:mt-3");

function Shelf({
	name,
	threads,
	...pick
}: Pick & { name: string; threads: shell$ThreadShell[] }) {
	if (!threads.length) return null;
	return (
		<section className={section}>
			<h2 className={shelfName}>
				{name}
				<Count>{threads.length}</Count>
			</h2>
			<Rows threads={threads} {...pick} />
		</section>
	);
}

export function ThreadList({ rows, ...pick }: Pick & { rows: ShellRows }) {
	const { text } = pick;
	return (
		<>
			<Shelf name={text.running} threads={rows.working} {...pick} />
			<Shelf name={text.pinned} threads={rows.pinned} {...pick} />
			{rows.projects.length === 0 && <Nothing>{text.noProjects}</Nothing>}
			{rows.projects.map(({ key, project, threads }) => (
				<section key={key} className={section}>
					<h2 className={groupName}>
						<Folder size={16} className="text-muted-foreground" />
						<span className="truncate">{project.title}</span>
						<Count>{threads.length}</Count>
					</h2>
					<Rows threads={threads} indented {...pick} />
				</section>
			))}
			<Shelf name={text.snoozed} threads={rows.snoozed} {...pick} />
			<Shelf name={text.settled} threads={rows.settled} {...pick} />
		</>
	);
}

/** How the connection is, and `retry` where trying again can help. `className` only places it. */
export function Connection({
	className,
	status,
	live,
	retry,
	text,
}: {
	className?: string;
	status: string;
	live: boolean;
	retry?: () => void;
	text: Text;
}) {
	return (
		<div
			className={cx(
				"flex min-h-[2.5rem] items-center gap-2 text-xs text-muted-foreground",
				className,
			)}
		>
			<p role="status" className="flex flex-1 items-center gap-2">
				{status}
				{live && <Dot color="success" />}
			</p>
			{retry && (
				<Button look="ghost" onClick={retry}>
					{text.retry}
				</Button>
			)}
		</div>
	);
}

/** The sidebar: a `notice` over the list, the list, and how the connection is under it. */
export function Sidebar({
	notice,
	children,
	connection,
}: {
	notice: ReactNode;
	children: ReactNode;
	connection: ReactNode;
}) {
	return (
		<>
			{notice}
			<div className="flex-1 overflow-auto overscroll-contain p-2">
				{children}
			</div>
			<footer className="shrink-0 border-t border-sidebar-border pr-2 pb-safe-bottom pl-[18px]">
				{connection}
			</footer>
		</>
	);
}

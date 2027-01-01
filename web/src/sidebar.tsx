import { Check, Folder, LoaderCircle } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "./controls/button";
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
}: {
	thread: shell$ThreadShell;
	text: Text;
}) {
	const state = activity(thread);
	const unread = isUnread(thread);
	return (
		<span
			className={`thread-state ${state}`}
			data-stands-out={unread || asking.includes(state)}
		>
			{state === "running" ? (
				<LoaderCircle size={12} className="spin" />
			) : unread && state === "done" ? (
				<Check size={12} />
			) : (
				(unread || asking.includes(state)) && <span className="dot" />
			)}
			{unread && <span className="unseen">{text.unread}</span>}
			{text[state]}
		</span>
	);
}

type Pick = { selected?: string; open: (thread: string) => void; text: Text };

function Rows({
	threads,
	selected,
	open,
	text,
}: Pick & { threads: shell$ThreadShell[] }) {
	if (!threads.length) return <p className="list-empty">{text.noThreads}</p>;
	return (
		<ul>
			{threads.map((thread) => (
				<li key={thread.id}>
					<button
						type="button"
						className="pickable thread-row"
						data-thread={thread.id}
						aria-current={thread.id === selected ? "page" : undefined}
						onClick={() => open(thread.id)}
					>
						<span className="thread-title">{thread.title}</span>
						<ThreadState thread={thread} text={text} />
					</button>
				</li>
			))}
		</ul>
	);
}

function Shelf({
	name,
	threads,
	...pick
}: Pick & { name: string; threads: shell$ThreadShell[] }) {
	if (!threads.length) return null;
	return (
		<section>
			<h2 className="shelf-name">
				{name}
				<span className="count">{threads.length}</span>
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
			{rows.projects.length === 0 && (
				<p className="list-empty">{text.noProjects}</p>
			)}
			{rows.projects.map(({ key, project, threads }) => (
				<section key={key} className="project">
					<h2 className="project-name">
						<Folder size={16} />
						<span>{project.title}</span>
						<span className="count">{threads.length}</span>
					</h2>
					<Rows threads={threads} {...pick} />
				</section>
			))}
			<Shelf name={text.snoozed} threads={rows.snoozed} {...pick} />
			<Shelf name={text.settled} threads={rows.settled} {...pick} />
		</>
	);
}

/** How the connection is, and `retry` where trying again can help. */
export function Connection({
	status,
	live,
	retry,
	text,
}: {
	status: string;
	live: boolean;
	retry?: () => void;
	text: Text;
}) {
	return (
		<div className="connection">
			<p role="status">
				{status}
				{live && <span className="dot" />}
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
			<div className="thread-list">{children}</div>
			<footer className="sidebar-footer">{connection}</footer>
		</>
	);
}

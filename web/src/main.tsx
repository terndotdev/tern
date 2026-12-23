import { type FormEvent, useState } from "react";
import { createRoot } from "react-dom/client";
import dark from "../../assets/icons/tern-dark.svg";
import light from "../../assets/icons/tern-light.svg";
import { takePairingCode } from "./auth";
import type { shell$ThreadShell } from "./protocol/generated";
import { needsHttps, startPwa } from "./pwa";
import { useSession } from "./session";
import { activity, isUnread, type ShellRows } from "./shell";
import { locale, messages } from "./status";
import { threadText } from "./thread-text";
import { ThreadView } from "./thread-view";
import "./style.css";
import "./thread.css";

const linkCode = takePairingCode(new URL(window.location.href), window.history);
const language = locale(navigator.language);
document.documentElement.lang = language;
const text = messages[language];

function Mark({ size }: { size: number }) {
	return (
		<picture>
			<source media="(prefers-color-scheme: dark)" srcSet={dark} />
			<img width={size} height={size} src={light} alt="" />
		</picture>
	);
}

function ThreadList({
	threads,
	open,
}: {
	threads: shell$ThreadShell[];
	open: (thread: shell$ThreadShell) => void;
}) {
	if (!threads.length) return <p className="empty-threads">{text.noThreads}</p>;
	return (
		<ul>
			{threads.map((thread) => {
				const state = activity(thread);
				return (
					<li key={thread.id}>
						<button
							className="thread thread-link"
							type="button"
							onClick={() => open(thread)}
						>
							<span className="thread-title">{thread.title}</span>
							{isUnread(thread) && (
								<span className="unread" role="img" aria-label={text.unread} />
							)}
							<span className={`thread-state ${state}`}>{text[state]}</span>
						</button>
					</li>
				);
			})}
		</ul>
	);
}

function Lists({
	rows,
	open,
}: {
	rows: ShellRows;
	open: (thread: shell$ThreadShell) => void;
}) {
	return (
		<div className="lists">
			{rows.working.length > 0 && (
				<section className="shelf">
					<h2>{text.running}</h2>
					<ThreadList open={open} threads={rows.working} />
				</section>
			)}
			{rows.pinned.length > 0 && (
				<section className="shelf">
					<h2>{text.pinned}</h2>
					<ThreadList open={open} threads={rows.pinned} />
				</section>
			)}
			{rows.projects.length === 0 && (
				<p className="empty-projects">{text.noProjects}</p>
			)}
			{rows.projects.map(({ key, project, threads }) => (
				<section className="project" key={key}>
					<h2>{project.title}</h2>
					<ThreadList open={open} threads={threads} />
				</section>
			))}
			{(["snoozed", "settled"] as const).map(
				(section) =>
					rows[section].length > 0 && (
						<section className="shelf" key={section}>
							<h2>{text[section]}</h2>
							<ThreadList open={open} threads={rows[section]} />
						</section>
					),
			)}
		</div>
	);
}

function App() {
	const session = useSession(linkCode);
	const [code, setCode] = useState("");
	const [selected, select] = useState<string>();
	const rows = session.rows;
	const thread =
		selected &&
		rows &&
		([...rows.working, ...rows.pinned, ...rows.snoozed, ...rows.settled].find(
			(row) => row.id === selected,
		) ??
			rows.projects
				.flatMap((group) => group.threads)
				.find((row) => row.id === selected));

	function submit(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		const value = code.trim();
		if (!value || session.pairing) return;
		setCode("");
		void session.connect(value);
	}

	if (!session.signedIn) {
		const problem =
			session.status !== "connecting" && session.status !== "live"
				? text[session.status]
				: null;
		return (
			<main className="pair">
				<Mark size={56} />
				<h1>{text.connectTitle}</h1>
				<p>{text.connectHint}</p>
				{needsHttps && <p>{text.installHttps}</p>}
				<form onSubmit={submit}>
					<label htmlFor="code">{text.code}</label>
					<input
						id="code"
						type="password"
						autoComplete="off"
						spellCheck={false}
						value={code}
						onChange={(event) => setCode(event.target.value)}
						required
					/>
					<button
						className="primary"
						type="submit"
						disabled={session.pairing || !code.trim()}
					>
						{session.pairing ? text.pairing : text.connect}
					</button>
				</form>
				<p className="error" role="status">
					{problem}
				</p>
			</main>
		);
	}

	return (
		<main className={thread ? "workspace thread-workspace" : "workspace"}>
			<header>
				<Mark size={30} />
				<span className="wordmark">tern</span>
				<button
					type="button"
					onClick={() => {
						select(undefined);
						session.signOut();
					}}
				>
					{text.signOut}
				</button>
			</header>
			{needsHttps && <p className="connection">{text.installHttps}</p>}
			{!thread && (
				<div className="workspace-title">
					<h1>{text.threads}</h1>
				</div>
			)}
			{session.status !== "live" && (
				<div className="connection">
					<p role="status">
						{session.pairing ? text.pairing : text[session.status]}
					</p>
					{!session.pairing && session.status !== "connecting" && (
						<button type="button" onClick={session.retry}>
							{text.retry}
						</button>
					)}
				</div>
			)}
			{thread && session.token ? (
				<ThreadView
					key={thread.id}
					thread={thread}
					token={session.token}
					rpc={session.rpc}
					operate={session.canOperate}
					back={() => select(undefined)}
					text={threadText[language]}
					labels={text}
				/>
			) : (
				rows && <Lists rows={rows} open={(thread) => select(thread.id)} />
			)}
		</main>
	);
}

startPwa();

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);

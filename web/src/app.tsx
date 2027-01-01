import { useState } from "react";
import { go, replace, up, usePlace } from "./address";
import { Tooltips } from "./controls/button";
import { Confirm } from "./controls/overlays";
import { Frame } from "./frame";
import { HttpNotice } from "./http-notice";
import { useRoomOverKeyboard } from "./layout";
import { Pairing } from "./pairing";
import { useSession } from "./session";
import type { ShellRows } from "./shell";
import { Connection, Sidebar, ThreadList, ThreadState } from "./sidebar";
import type { messages } from "./status";
import type { ThreadText } from "./thread-text";
import { ThreadView } from "./thread-view";

/** The thread of that id and the name of its project, if the list has it. */
function find(rows: ShellRows, id: string) {
	const thread = [
		...rows.working,
		...rows.pinned,
		...rows.snoozed,
		...rows.settled,
		...rows.projects.flatMap((group) => group.threads),
	].find((thread) => thread.id === id);
	const group = rows.projects.find(
		({ project, threads }) =>
			project.id === thread?.projectId || threads.some((row) => row.id === id),
	);
	return thread && { thread, project: group?.project.title };
}

export function App({
	linkCode,
	text,
	threadText,
}: {
	/** The code of the pairing link the page was opened with. */
	linkCode: string | null;
	text: typeof messages.en;
	threadText: ThreadText;
}) {
	useRoomOverKeyboard();
	const session = useSession(linkCode);
	const place = usePlace();
	const [signingOut, askToSignOut] = useState(false);
	const { rows, status } = session;

	if (!session.signedIn) {
		return (
			<Pairing
				pairing={session.pairing}
				problem={
					status !== "connecting" && status !== "live" ? text[status] : null
				}
				connect={(code) => void session.connect(code)}
				text={text}
			/>
		);
	}

	const selected = place.screen === "thread" ? place.thread : undefined;
	const open = rows && selected ? find(rows, selected) : undefined;
	const live = status === "live";
	const waits = live || session.pairing || status === "connecting";
	const connection = (
		<Connection
			status={
				live ? text.connected : session.pairing ? text.pairing : text[status]
			}
			live={live}
			retry={waits ? undefined : session.retry}
			text={text}
		/>
	);

	return (
		<Tooltips>
			<Frame
				thread={selected}
				up={up}
				text={{ ...text, back: threadText.back }}
				menu={[[{ label: text.signOut, act: () => askToSignOut(true) }]]}
				sidebar={(close) => (
					<Sidebar notice={<HttpNotice text={text} />} connection={connection}>
						{rows && (
							<ThreadList
								rows={rows}
								selected={selected}
								open={(thread) => {
									go({ screen: "thread", thread });
									close();
								}}
								text={text}
							/>
						)}
					</Sidebar>
				)}
				place={
					<div className="breadcrumb">
						{open?.project && (
							<>
								<span className="crumb-project">{open.project}</span>
								<span className="crumb-slash">/</span>
							</>
						)}
						<h1>{open?.thread.title}</h1>
					</div>
				}
				state={open && <ThreadState thread={open.thread} text={text} />}
				connection={!live && connection}
			>
				{open && session.token ? (
					<ThreadView
						key={open.thread.id}
						thread={open.thread}
						token={session.token}
						rpc={session.rpc}
						operate={session.canOperate}
						text={threadText}
						labels={text}
					/>
				) : (
					<p className="empty-view">
						{!rows
							? text.loading
							: selected
								? text.notFound
								: text.selectThread}
					</p>
				)}
			</Frame>
			<Confirm
				open={signingOut}
				close={() => askToSignOut(false)}
				title={text.signOutTitle}
				body={text.signOutBody}
				cancel={text.cancel}
				confirm={text.signOut}
				act={() => {
					replace({ screen: "list" });
					session.signOut();
				}}
			/>
		</Tooltips>
	);
}

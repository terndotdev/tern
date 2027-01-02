import { useState } from "react";
import { go, replace, up, usePlace } from "./address";
import { Tooltips } from "./controls/button";
import { cx } from "./controls/classes";
import { Empty } from "./controls/empty";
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
	const connection = (className?: string) => (
		<Connection
			className={className}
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
					<Sidebar
						notice={<HttpNotice text={text} />}
						connection={connection()}
					>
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
					<div className="flex min-w-0 flex-1 gap-2 px-3 font-medium phone:flex-col phone:gap-0 phone:pl-0">
						{open?.project && (
							<>
								<span className="truncate text-muted-foreground phone:text-xs phone:leading-[1rem] phone:font-normal">
									{open.project}
								</span>
								<span className="text-muted-foreground phone:hidden">/</span>
							</>
						)}
						<h1 className="truncate">{open?.thread.title}</h1>
					</div>
				}
				state={
					open && (
						<ThreadState className="mr-4" thread={open.thread} text={text} />
					)
				}
				connection={
					!live &&
					connection(cx("shrink-0 border-b border-border px-6 py-1 phone:px-4"))
				}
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
					<Empty>
						{!rows
							? text.loading
							: selected
								? text.notFound
								: text.selectThread}
					</Empty>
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

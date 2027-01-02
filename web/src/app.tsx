import { MessagesSquare } from "lucide-react";
import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import { go, placeAt, replace, up, usePlace } from "./address";
import { Tooltips } from "./controls/button";
import { cx } from "./controls/classes";
import { Empty } from "./controls/empty";
import { SearchField } from "./controls/field";
import { Confirm } from "./controls/overlays";
import { Frame } from "./frame";
import { HttpNotice } from "./http-notice";
import { useRoomOverKeyboard } from "./layout";
import { Pairing } from "./pairing";
import { type Session, useSession } from "./session";
import { Connection, Sidebar } from "./sidebar";
import type { Desk, View, Words } from "./state/desk";
import { ThreadList } from "./state/list";
import { ProjectBadge, ThreadStatus } from "./state/marks";
import type { messages } from "./status";
import type { ThreadText } from "./thread-text";
import { ThreadView } from "./thread-view";

type Text = typeof messages.en;

/** What is to say about the form or the connection, if it is not as it should be. */
function issueOf({ form, link }: View, signedIn: boolean, text: Text) {
	const down = signedIn && link.kind === "disconnected";
	const issue = form.problem ?? (down ? link.reason : null);
	return issue === null
		? null
		: (text[issue as keyof Text] ?? text.unavailable);
}

/**
 * Keeps the address and the state at one thread. The user goes by either, and the state alone
 * goes on where a thread is done with. A thread that is gone keeps its address, which says so.
 */
function useSameThread(desk: Desk, view: View, signedIn: boolean) {
	const place = usePlace();
	const address = place.screen === "thread" ? place.thread : null;
	useLayoutEffect(() => {
		if (signedIn) desk.ask({ kind: "go", thread: address });
	}, [desk, address, signedIn]);
	const { thread } = view.place;
	useLayoutEffect(() => {
		const now = placeAt(window.location.pathname);
		if (thread !== null && !(now.screen === "thread" && now.thread === thread))
			go({ screen: "thread", thread });
	}, [thread]);
	return address ?? undefined;
}

/** A part of where the thread is. On a phone the two are one over the other. */
const crumb = cx("truncate not-phone:letters-middle");

export function App({
	session,
	text,
	words,
	threadText,
}: {
	session: Session;
	text: Text;
	words: Words;
	threadText: ThreadText;
}) {
	useRoomOverKeyboard();
	const { desk } = session;
	const { signedIn, token, canOperate, rpc } = useSession(session);
	const view = useSyncExternalStore(desk.subscribe, desk.view);
	const selected = useSameThread(desk, view, signedIn);
	const [query, setQuery] = useState("");
	const [signingOut, askToSignOut] = useState(false);
	const { form, link, place, rows } = view;
	const issue = issueOf(view, signedIn, text);

	if (!signedIn) {
		return (
			<Pairing
				pairing={form.pairing}
				problem={issue}
				connect={(typed) => session.pair(typed)}
				text={text}
			/>
		);
	}

	const live = link.kind === "connected";
	const open = (place.thread === selected && place.open) || undefined;
	// The list of before shows while the connection is away.
	const listed = live || rows.length > 0;
	const well = live && !issue && !form.pairing;
	const connection = (className?: string) => (
		<Connection
			className={className}
			status={
				form.pairing
					? text.pairing
					: (issue ?? (live ? text.connected : text.connecting))
			}
			link={well ? "connected" : issue && !form.pairing ? "down" : "connecting"}
			retry={issue && !form.pairing ? () => session.retry() : undefined}
			text={text}
		/>
	);
	const search = (query: string, composing: boolean) => {
		setQuery(query);
		desk.ask({ kind: "search", query, composing });
	};

	return (
		<Tooltips>
			<Frame
				thread={selected}
				up={up}
				text={{ ...text, ...words, back: threadText.back }}
				menu={[[{ label: text.signOut, act: () => askToSignOut(true) }]]}
				sidebar={(close) => (
					<Sidebar
						notice={<HttpNotice text={text} />}
						search={
							<SearchField
								label={words.search}
								clear={text.clear}
								query={query}
								search={search}
							/>
						}
						note={
							view.noneMatch
								? words.noMatch
								: live && !rows.length
									? text.noProjects
									: null
						}
						connection={connection()}
					>
						<ThreadList
							rows={rows}
							desk={desk}
							text={words}
							searching={query.trim() !== ""}
							picked={close}
						/>
					</Sidebar>
				)}
				place={
					<div className="flex min-w-0 flex-1 items-center gap-3 pr-2 pl-3 font-medium phone:flex-col phone:items-start phone:gap-0 phone:pl-0">
						{open?.project && (
							<>
								<span className="flex max-w-full min-w-0 items-center gap-1.5 text-muted-foreground phone:text-xs phone:leading-[1rem] phone:font-normal">
									<ProjectBadge badge={open.badge} small />
									<span className={crumb}>{open.project}</span>
								</span>
								<span className="letters-middle font-normal text-muted-foreground phone:hidden">
									/
								</span>
							</>
						)}
						<h1 className={cx(crumb, "max-w-[420px] phone:max-w-full")}>
							{open?.title}
						</h1>
					</div>
				}
				state={
					open?.status && <ThreadStatus className="mr-4" said={open.status} />
				}
				connection={
					!well &&
					connection(cx("shrink-0 border-b border-border px-6 py-1 phone:px-4"))
				}
			>
				{open && selected && token ? (
					<ThreadView
						key={selected}
						id={selected}
						title={open.title}
						token={token}
						rpc={live ? rpc : undefined}
						operate={canOperate}
						text={threadText}
						labels={text}
					/>
				) : (
					<Empty icon={!selected && listed ? MessagesSquare : undefined}>
						{!selected && listed
							? text.selectThread
							: selected && live
								? text.notFound
								: text.loading}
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
					setQuery("");
					session.signOut();
				}}
			/>
		</Tooltips>
	);
}

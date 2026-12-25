import { type FormEvent, useEffect, useRef, useState } from "react";
import { Virtuoso, type VirtuosoHandle } from "react-virtuoso";
import { browserFetch } from "./auth";
import {
	type command$Command,
	ORCHESTRATION_PROTOCOL_VERSION,
	type shell$ThreadShell,
	type thread$ApprovalDecision,
	type thread$ThreadHistoryPage,
} from "./protocol/generated";
import { type RpcConnection, RpcError } from "./rpc";
import { activity, hasLiveRun } from "./shell";
import type { messages } from "./status";
import {
	canAnswer,
	commandId,
	type KnownItem,
	knownItem,
	reply,
	replyBlocked,
	rowKey,
	ThreadProjection,
} from "./thread";
import { ConversationRow, MessageMarkdown } from "./thread-content";
import type { ThreadText } from "./thread-text";

type Reply = Extract<command$Command, { type: "message.dispatch" }>;
type Response = Extract<command$Command, { type: "runtime-request.respond" }>;
type CommandState<C> = {
	command: C;
	state: "pending" | "accepted" | "failed" | "uncertain";
};

async function dispatch(rpc: RpcConnection, command: command$Command) {
	const result = await rpc.call("orchestration.dispatchCommand", command);
	if (!Number.isSafeInteger(result?.sequence)) throw new RpcError("protocol");
}

function operatingPermissionMissing(error: unknown) {
	return (
		error instanceof RpcError &&
		error.kind === "forbidden" &&
		error.requiredPermission === "orchestration:operate"
	);
}

function failure(error: unknown) {
	return error instanceof RpcError &&
		["forbidden", "failed"].includes(error.kind)
		? "failed"
		: "uncertain";
}

function Approval({
	item,
	enabled,
	rpc,
	text,
	onForbidden,
}: {
	item: Extract<KnownItem, { type: "approval_request" }>;
	enabled: boolean;
	rpc?: RpcConnection;
	text: ThreadText;
	onForbidden: () => void;
}) {
	const [attempt, setAttempt] = useState<CommandState<Response>>();
	const pending = useRef(false);
	const busy = attempt?.state === "pending" || attempt?.state === "accepted";
	const headings: Record<string, string> = {
		command: text.command,
		"file-change": text.fileChange,
		"file-read": text.fileRead,
		permission: text.permission,
		"mcp-elicitation": text.appAccess,
	};
	const heading =
		item.toolName === "ExitPlanMode"
			? text.planApproval
			: (headings[item.requestKind] ?? text.approval);
	const defaults = [
		{ decision: "decline", label: text.decline },
		{ decision: "accept", label: text.approve },
	] as const;
	const options = item.options?.length ? item.options : defaults;
	const inline = options.filter(
		({ decision }) => decision === "accept" || decision === "decline",
	);
	const others = options.filter(
		({ decision }) => decision !== "accept" && decision !== "decline",
	);

	function disabled(decision: thread$ApprovalDecision) {
		return (
			!enabled ||
			busy ||
			(attempt?.state === "uncertain" && attempt.command.decision !== decision)
		);
	}

	async function answer(decision: thread$ApprovalDecision) {
		if (!rpc || !enabled || busy || pending.current) return;
		const command =
			attempt?.state === "uncertain"
				? attempt.command
				: {
						type: "runtime-request.respond" as const,
						commandId: commandId(),
						threadId: item.threadId,
						requestId: item.requestId,
						decision,
					};
		pending.current = true;
		setAttempt({ command, state: "pending" });
		try {
			await dispatch(rpc, command);
			setAttempt({ command, state: "accepted" });
		} catch (error) {
			if (operatingPermissionMissing(error)) onForbidden();
			setAttempt({ command, state: failure(error) });
		} finally {
			pending.current = false;
		}
	}

	return (
		<section className="approval-card" aria-label={heading}>
			<h2>{heading}</h2>
			{item.prompt &&
				(item.requestKind === "command" ? (
					<pre>{item.prompt}</pre>
				) : (
					<MessageMarkdown text={item.prompt} />
				))}
			{item.reason && <MessageMarkdown text={item.reason} />}
			<div className="approval-actions">
				<p role="status">{busy ? text.submitting : text.waiting}</p>
				{inline.map(({ decision, label }) => (
					<button
						key={decision}
						type="button"
						className={decision === "accept" ? "primary" : undefined}
						disabled={disabled(decision)}
						onClick={() => void answer(decision)}
					>
						{label}
					</button>
				))}
				{others.length > 0 && (
					<details className="approval-more">
						<summary>{text.more}</summary>
						{others.map((option) => (
							<div key={option.decision}>
								<button
									type="button"
									disabled={disabled(option.decision)}
									onClick={() => void answer(option.decision)}
								>
									{option.label}
								</button>
								{"warning" in option && option.warning && (
									<p>{option.warning}</p>
								)}
							</div>
						))}
					</details>
				)}
			</div>
			{(attempt?.state === "failed" || attempt?.state === "uncertain") && (
				<p className="error" role="alert">
					{text[attempt.state]}
				</p>
			)}
		</section>
	);
}

export function ThreadView({
	thread,
	rpc,
	token,
	operate,
	back,
	text,
	labels,
}: {
	thread: shell$ThreadShell;
	rpc?: RpcConnection;
	token: string;
	operate: boolean;
	back: () => void;
	text: ThreadText;
	labels: typeof messages.en;
}) {
	const [view, setView] = useState(() =>
		new ThreadProjection(thread.id).view(),
	);
	const [streamError, setStreamError] = useState(false);
	const [retry, setRetry] = useState(0);
	const [loadedRpc, setLoadedRpc] = useState<RpcConnection>();
	const [loading, setLoading] = useState(false);
	const [historyError, setHistoryError] = useState(false);
	const [draft, setDraft] = useState("");
	const [attempt, setAttempt] = useState<CommandState<Reply>>();
	const [forbidden, setForbidden] = useState(false);
	const [atBottom, setAtBottom] = useState(true);
	const model = useRef<ThreadProjection>(null);
	const history = useRef<AbortController>(null);
	const sending = useRef(false);
	const list = useRef<VirtuosoHandle>(null);
	const id = thread.id;

	useEffect(() => {
		if (!rpc) return;
		const projection = new ThreadProjection(id, retry);
		let active = true;
		let scheduled = false;
		model.current = projection;
		setLoadedRpc(undefined);
		setStreamError(false);
		setHistoryError(false);
		setLoading(false);
		const timeout = setTimeout(() => setStreamError(true), 15000);
		const stop = rpc.subscribe(
			"orchestration.subscribeThread",
			{
				threadId: id,
				requestCompletionMarker: true,
				acceptBoundedSnapshot: true,
			},
			(frame) => {
				if (!projection.apply(frame)) return;
				if (frame.kind === "snapshot") {
					history.current?.abort();
					history.current = null;
					setLoading(false);
					setHistoryError(false);
				}
				if (scheduled) return;
				scheduled = true;
				queueMicrotask(() => {
					scheduled = false;
					if (!active) return;
					const next = projection.view();
					setView(next);
					if (next.synchronized) {
						clearTimeout(timeout);
						setStreamError(false);
						setLoadedRpc(rpc);
					}
				});
			},
			(error) => {
				clearTimeout(timeout);
				setLoadedRpc(undefined);
				if (error?.kind !== "closed") setStreamError(true);
			},
		);
		return () => {
			active = false;
			clearTimeout(timeout);
			history.current?.abort();
			history.current = null;
			model.current = null;
			stop();
		};
	}, [rpc, id, retry]);

	const connected = Boolean(
		rpc && loadedRpc === rpc && view.synchronized && !streamError,
	);
	const state = activity(thread);
	// A thread that only waits on background work has no run to queue behind.
	const running = !thread.pendingRuntimeRequest && hasLiveRun(thread);
	const closed = view.closed || Boolean(thread.archivedAt || thread.deletedAt);
	const reason = replyBlocked(
		connected,
		operate && !forbidden,
		closed,
		view.pending || Boolean(thread.pendingRuntimeRequest),
	);
	const pending = [...view.requests.values()].filter(
		(request) => request.status === "pending",
	);
	const approvalItems = new Map(
		view.rows.flatMap(({ item, visibility }) =>
			visibility === "local" && knownItem(item, "approval_request")
				? [[item.requestId, item] as const]
				: [],
		),
	);
	const rows = view.rows;

	async function loadEarlier() {
		const projection = model.current;
		const cursor = view.cursor;
		if (!projection || !cursor || history.current || !connected) return;
		const request = new AbortController();
		history.current = request;
		setLoading(true);
		setHistoryError(false);
		try {
			const response = await browserFetch(
				`/api/orchestration/threads/${encodeURIComponent(id)}/history?cursor=${encodeURIComponent(cursor)}`,
				request.signal,
				{
					headers: {
						Authorization: `Bearer ${token}`,
						"x-tern-orchestration-protocol": String(
							ORCHESTRATION_PROTOCOL_VERSION,
						),
					},
				},
			);
			if (!response.ok) throw new Error("history");
			const page: thread$ThreadHistoryPage = await response.json();
			if (
				!request.signal.aborted &&
				projection.prepend(cursor, view.revision, page)
			)
				setView(projection.view());
		} catch {
			if (!request.signal.aborted) setHistoryError(true);
		} finally {
			if (history.current === request) {
				history.current = null;
				setLoading(false);
			}
		}
	}

	async function send(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		if (!rpc || reason || !draft.trim() || sending.current) return;
		const command =
			attempt?.state === "uncertain"
				? attempt.command
				: reply(id, draft, running);
		sending.current = true;
		setAttempt({ command, state: "pending" });
		try {
			await dispatch(rpc, command);
			setDraft("");
			setAttempt(undefined);
		} catch (error) {
			if (operatingPermissionMissing(error)) setForbidden(true);
			setAttempt({ command, state: failure(error) });
		} finally {
			sending.current = false;
		}
	}

	return (
		<section className="conversation">
			<div className="conversation-heading">
				<button type="button" onClick={back}>
					← {text.back}
				</button>
				<div className="conversation-title">
					<h1>{thread.title}</h1>
					<span className={`thread-state ${state}`}>{labels[state]}</span>
				</div>
			</div>
			{streamError && (
				<div className="history-controls">
					<p className="error" role="alert">
						{text.loadError}
					</p>
					<button type="button" onClick={() => setRetry((value) => value + 1)}>
						{labels.retry}
					</button>
				</div>
			)}
			{view.cursor && (
				<div className="history-controls">
					<button
						type="button"
						disabled={!connected || loading}
						onClick={() => void loadEarlier()}
					>
						{loading ? text.loading : text.older}
					</button>
					{historyError && (
						<p className="error" role="alert">
							{text.historyError}
						</p>
					)}
				</div>
			)}
			{rows.length ? (
				<Virtuoso
					ref={list}
					key={`${retry}/${view.revision}/${loadedRpc === rpc}`}
					className="conversation-scroll"
					aria-label={thread.title}
					data={rows}
					firstItemIndex={view.firstIndex}
					initialTopMostItemIndex={{ index: rows.length - 1, align: "end" }}
					alignToBottom
					followOutput={(bottom) => (bottom ? "auto" : false)}
					atBottomStateChange={setAtBottom}
					atBottomThreshold={56}
					increaseViewportBy={180}
					computeItemKey={(_, row) => rowKey(row)}
					itemContent={(_, row) => (
						<ConversationRow
							row={row}
							rpc={connected ? rpc : undefined}
							text={text}
						/>
					)}
				/>
			) : (
				<div className="conversation-scroll conversation-empty">
					<p role="status">{connected ? text.empty : text.loading}</p>
				</div>
			)}
			{!atBottom && rows.length > 0 && (
				<button
					className="latest-button"
					type="button"
					onClick={() =>
						list.current?.scrollToIndex({ index: "LAST", align: "end" })
					}
				>
					{text.latest}
				</button>
			)}
			<div className="conversation-footer">
				{pending.map((request) => {
					const item = approvalItems.get(request.id);
					return item ? (
						<Approval
							key={request.id}
							item={item}
							enabled={
								connected &&
								operate &&
								!forbidden &&
								!closed &&
								canAnswer(request)
							}
							rpc={rpc}
							text={text}
							onForbidden={() => setForbidden(true)}
						/>
					) : null;
				})}
				{pending.some((request) => !canAnswer(request)) && (
					<p>{text.unavailable}</p>
				)}
				{pending.some((request) => !approvalItems.has(request.id)) && (
					<p>{text.desktopAnswer}</p>
				)}
				<form className="reply-form" onSubmit={send}>
					<label htmlFor="reply">{text.reply}</label>
					<textarea
						id="reply"
						value={draft}
						rows={2}
						onChange={(event) => setDraft(event.target.value)}
						readOnly={
							attempt?.state === "pending" || attempt?.state === "uncertain"
						}
						aria-describedby={reason ? "reply-reason" : undefined}
					/>
					<div className="reply-actions">
						{reason && (
							<p id="reply-reason" role="status">
								{text[reason]}
							</p>
						)}
						<button
							className="primary"
							type="submit"
							disabled={
								Boolean(reason) || !draft.trim() || attempt?.state === "pending"
							}
						>
							{attempt?.state === "pending"
								? text.sending
								: attempt?.state === "uncertain"
									? labels.retry
									: running
										? text.queue
										: text.send}
						</button>
					</div>
					{(attempt?.state === "failed" || attempt?.state === "uncertain") && (
						<p className="error" role="alert">
							{text[attempt.state]}
						</p>
					)}
				</form>
			</div>
		</section>
	);
}

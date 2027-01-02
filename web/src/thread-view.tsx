import {
	ArrowDown,
	ArrowUp,
	Eye,
	Hammer,
	ListPlus,
	type LucideIcon,
	Shield,
	SquarePen,
	Terminal,
	Wrench,
} from "lucide-react";
import {
	type FormEvent,
	type ReactNode,
	useEffect,
	useRef,
	useState,
} from "react";
import { Virtuoso } from "react-virtuoso";
import { browserFetch } from "./auth";
import { Button, IconButton, InlineAction } from "./controls/button";
import { cx } from "./controls/classes";
import { Empty } from "./controls/empty";
import { Menu } from "./controls/overlays";
import { Problem } from "./controls/problem";
import { useFollow } from "./follow";
import {
	type command$Command,
	ORCHESTRATION_PROTOCOL_VERSION,
	type shell$ThreadShell,
	type thread$ApprovalDecision,
	type thread$ThreadHistoryPage,
} from "./protocol/generated";
import { type RpcConnection, RpcError } from "./rpc";
import { hasLiveRun } from "./shell";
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
import {
	ConversationRow,
	MessageMarkdown,
	rowClass,
	stepClass,
	underStepClass,
} from "./thread-content";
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

/** As `approval_icon` in crates/conversation-view/src/approvals.rs. */
const approvalIcons: Record<string, LucideIcon> = {
	command: Terminal,
	"file-change": SquarePen,
	"file-read": Eye,
	"mcp-elicitation": Hammer,
};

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

	const Icon = approvalIcons[item.requestKind] ?? Wrench;
	return (
		<section aria-label={heading}>
			<div className={cx(stepClass, "items-start text-foreground")}>
				<Icon size={16} className="mt-1 w-6 text-muted-foreground" />
				{item.prompt ? (
					item.requestKind === "command" ? (
						<code className="text-code leading-[1.5rem]">{item.prompt}</code>
					) : (
						<MessageMarkdown text={item.prompt} />
					)
				) : (
					<span>{heading}</span>
				)}
			</div>
			<div className={cx(underStepClass, "text-xs text-muted-foreground")}>
				{item.reason && <MessageMarkdown text={item.reason} />}
				<div className="flex flex-wrap items-center gap-x-3 gap-y-1 touch:gap-2">
					<p
						role="status"
						className="inline-flex items-center gap-1 text-foreground touch:w-full"
					>
						<Shield size={12} className="text-warning" />
						{busy ? text.submitting : text.waiting}
					</p>
					{inline.map(({ decision, label }) => (
						<InlineAction
							key={decision}
							strong={decision === "accept"}
							disabled={disabled(decision)}
							onClick={() => void answer(decision)}
						>
							{label}
						</InlineAction>
					))}
					{others.length > 0 && (
						<Menu
							disabled={!enabled || busy}
							trigger={<InlineAction>{text.more}</InlineAction>}
							groups={[
								others.map((option) => ({
									label: option.label,
									note: ("warning" in option && option.warning) || undefined,
									disabled: disabled(option.decision),
									act: () => void answer(option.decision),
								})),
							]}
						/>
					)}
				</div>
				{(attempt?.state === "failed" || attempt?.state === "uncertain") && (
					<Problem role="alert">{text[attempt.state]}</Problem>
				)}
			</div>
		</section>
	);
}

const aboveComposer = cx("flex items-center gap-2 px-3 pb-2");

type Ends = { older: ReactNode; asks: ReactNode };

/**
 * What the list has before its first row and after its last. They read the list's `context`:
 * a component made anew at each render would be taken out and put in again every time.
 */
const ends = {
	Header: ({ context }: { context: Ends }) => context.older,
	Footer: ({ context }: { context: Ends }) => context.asks,
};

export function ThreadView({
	thread,
	rpc,
	token,
	operate,
	text,
	labels,
}: {
	thread: shell$ThreadShell;
	rpc?: RpcConnection;
	token: string;
	operate: boolean;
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
	const { atEnd, toEnd, props: follow } = useFollow();
	const model = useRef<ThreadProjection>(null);
	const history = useRef<AbortController>(null);
	const sending = useRef(false);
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
	// A pending approval shows at the end, where it can be answered.
	const asked = new Set(
		pending.map((request) => approvalItems.get(request.id)?.id),
	);
	const rows = view.rows.filter(
		({ item, visibility }) => visibility !== "local" || !asked.has(item.id),
	);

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
			toEnd();
		} catch (error) {
			if (operatingPermissionMissing(error)) setForbidden(true);
			setAttempt({ command, state: failure(error) });
		} finally {
			sending.current = false;
		}
	}

	const older = (
		<div className="column grid justify-items-center py-3">
			{view.cursor && (
				<Button
					look="ghost"
					disabled={!connected || loading}
					onClick={() => void loadEarlier()}
				>
					{loading ? text.loading : text.older}
				</Button>
			)}
			{historyError && <Problem role="alert">{text.historyError}</Problem>}
		</div>
	);
	const asks = (
		<div className={cx(rowClass, "pt-1 pb-3")}>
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
				<p className="text-muted-foreground">{text.unavailable}</p>
			)}
			{pending.some((request) => !approvalItems.has(request.id)) && (
				<p className="text-muted-foreground">{text.desktopAnswer}</p>
			)}
		</div>
	);
	const underWay = attempt?.state === "pending";
	const sendLabel = underWay
		? text.sending
		: attempt?.state === "uncertain"
			? labels.retry
			: running
				? text.queue
				: text.send;
	return (
		<section
			className="flex min-h-0 flex-1 flex-col [--gutter:24px] phone:[--gutter:16px]"
			aria-label={thread.title}
		>
			{rows.length ? (
				<Virtuoso
					{...follow}
					key={`${retry}/${view.revision}/${loadedRpc === rpc}`}
					className="min-h-0 flex-1 overscroll-contain"
					data={rows}
					firstItemIndex={view.firstIndex}
					initialTopMostItemIndex={{ index: rows.length - 1, align: "end" }}
					alignToBottom
					increaseViewportBy={180}
					computeItemKey={(_, row) => rowKey(row)}
					context={{ older, asks }}
					components={ends}
					itemContent={(_, row) => (
						<ConversationRow
							row={row}
							rpc={connected ? rpc : undefined}
							text={text}
						/>
					)}
				/>
			) : (
				<Empty role="status">{connected ? text.empty : text.loading}</Empty>
			)}
			<div className="relative column shrink-0 pb-[max(16px,var(--spacing-safe-bottom))] phone:pb-[max(12px,var(--spacing-safe-bottom))] phone:[--gutter:12px] keyboard:pb-2">
				{!atEnd && rows.length > 0 && (
					<IconButton
						look="floating"
						className="absolute bottom-[calc(100%+12px)] left-1/2 -translate-x-1/2"
						icon={ArrowDown}
						label={text.latest}
						onClick={toEnd}
					/>
				)}
				{streamError && (
					<div className={aboveComposer}>
						<Problem role="alert" className="flex-1">
							{text.loadError}
						</Problem>
						<Button look="ghost" onClick={() => setRetry((value) => value + 1)}>
							{labels.retry}
						</Button>
					</div>
				)}
				{(attempt?.state === "failed" || attempt?.state === "uncertain") && (
					<div className={aboveComposer}>
						<Problem role="alert" className="flex-1">
							{text[attempt.state]}
						</Problem>
					</div>
				)}
				<form
					className="grid gap-1 rounded-2xl border border-input-border bg-background p-1.5 shadow-field focus-within:border-ring dark:bg-popover dark:shadow-none"
					onSubmit={send}
				>
					<textarea
						// Two lines at first, growing to ten where the browser can.
						className="field-sizing-content max-h-[min(10lh,40dvh)] min-h-[calc(2lh+8px)] w-full resize-none px-1.5 pt-2 leading-relaxed outline-none"
						aria-label={text.reply}
						placeholder={text.placeholder}
						value={draft}
						rows={2}
						onChange={(event) => setDraft(event.target.value)}
						readOnly={underWay || attempt?.state === "uncertain"}
						aria-describedby={reason ? "reply-reason" : undefined}
					/>
					<div className="flex items-center gap-2">
						<p
							id="reply-reason"
							role="status"
							className="flex-1 pl-1.5 text-xs text-muted-foreground"
						>
							{reason && text[reason]}
						</p>
						<IconButton
							type="submit"
							look="primary"
							icon={running ? ListPlus : ArrowUp}
							label={sendLabel}
							disabled={Boolean(reason) || !draft.trim() || underWay}
						/>
					</div>
				</form>
			</div>
		</section>
	);
}

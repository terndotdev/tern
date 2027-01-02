import type {
	command$Command,
	thread$AppThread,
	thread$ProjectedTurnItem,
	thread$Run,
	thread$RunAttempt,
	thread$RunStatus,
	thread$RuntimeRequest,
	thread$ThreadHistoryPage,
	thread$ThreadProjection,
	thread$ThreadStreamItem,
	thread$TurnItem,
} from "./protocol/generated";

export function record(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function entity(
	value: unknown,
): value is Record<string, unknown> & { id: string } {
	return record(value) && typeof value.id === "string";
}

/** The generated union also accepts future item kinds. Render those as a generic row. */
type Known<T> = T extends { type: infer Kind }
	? string extends Kind
		? never
		: T
	: never;
export type KnownItem = Known<thread$TurnItem>;
export function knownItem<T extends KnownItem["type"]>(
	item: thread$TurnItem,
	type: T,
): item is Extract<KnownItem, { type: T }> {
	return item.type === type;
}

export function contentItem(
	item: thread$TurnItem,
):
	| KnownItem
	| (Pick<thread$TurnItem, "id" | "title" | "status"> & { type: "other" }) {
	switch (item.type) {
		case "user_message":
		case "assistant_message":
		case "approval_request":
		case "command_execution":
		case "file_change":
		case "dynamic_tool":
		case "todo_list":
		case "file_search":
		case "web_search":
		case "reasoning":
		case "proposed_plan":
		case "system_notice":
		case "error":
		case "notification":
			return item as KnownItem;
		default:
			return {
				id: item.id,
				title: item.title,
				status: item.status,
				type: "other",
			};
	}
}

export function rowKey(row: thread$ProjectedTurnItem) {
	return JSON.stringify([row.sourceThreadId, row.sourceItemId]);
}

function more(cursor: string | null | undefined, hasMore: boolean | undefined) {
	return hasMore && typeof cursor === "string" && cursor ? cursor : null;
}

const live = new Set<string>([
	"queued",
	"preparing",
	"starting",
	"running",
	"waiting",
] satisfies thread$RunStatus[]);

export class ThreadProjection {
	private sequence = -1;
	private rows: thread$ProjectedTurnItem[] = [];
	private readonly runs = new Map<string, thread$Run>();
	private readonly attempts = new Map<string, thread$RunAttempt>();
	private readonly items = new Map<string, thread$TurnItem>();
	private readonly requests = new Map<string, thread$RuntimeRequest>();
	private thread?: thread$AppThread;
	private cursor: string | null = null;
	private synchronized = false;
	private firstIndex = 1_000_000_000;
	private revision: number;

	constructor(
		readonly id: string,
		revision = 0,
	) {
		this.revision = revision;
	}

	private visible(row: thread$ProjectedTurnItem) {
		const item = row.item;
		if (item.type === "thread_created") return false;
		if (row.visibility !== "local") return true;
		const run = this.runs.get(item.runId ?? "");
		if (run?.status === "rolled_back") return false;
		if (
			knownItem(item, "user_message") &&
			item.inputIntent === "queued_turn" &&
			(run?.status === "queued" ||
				(run?.status === "cancelled" && !run.startedAt))
		)
			return false;
		if (item.type !== "run_interrupt_result") return true;
		return (
			![...this.attempts.values()].some(
				(attempt) =>
					attempt.status === "superseded" &&
					attempt.rootNodeId === item.nodeId &&
					attempt.runId === item.runId,
			) ||
			[...this.items.values()].some(
				(other) =>
					other.type === "run_interrupt_request" && other.runId === item.runId,
			)
		);
	}

	view() {
		return {
			rows: this.rows.filter((row) => this.visible(row)),
			cursor: this.cursor,
			synchronized: this.synchronized,
			firstIndex: this.firstIndex,
			revision: this.revision,
			/** A message waits behind what runs. Work in the background alone holds none up. */
			running: [...this.runs.values()].some(({ status }) => live.has(status)),
			closed: Boolean(this.thread?.archivedAt || this.thread?.deletedAt),
			requests: new Map(this.requests),
			pending: [...this.requests.values()].some(
				(request) => request.status === "pending",
			),
		};
	}

	apply(frame: thread$ThreadStreamItem) {
		if (!record(frame)) return false;
		if (
			frame.kind === "snapshot" &&
			"projection" in frame &&
			Number.isSafeInteger(frame.snapshotSequence) &&
			frame.projection?.thread?.id === this.id
		) {
			this.snapshot(frame.projection);
			this.sequence = frame.snapshotSequence;
			this.cursor = more(frame.historyCursor, frame.hasMoreHistory);
			this.synchronized = false;
			this.revision++;
			return true;
		}
		if (frame.kind === "synchronized" && this.thread) {
			this.synchronized = true;
			return true;
		}
		if (
			frame.kind !== "event" ||
			!("sequence" in frame) ||
			!Number.isSafeInteger(frame.sequence) ||
			frame.sequence <= this.sequence ||
			!this.thread
		)
			return false;
		const event = frame.event;
		if (!record(event) || event.threadId !== this.id || !entity(event.payload))
			return false;
		const payload = event.payload;
		this.sequence = frame.sequence;
		switch (event.type) {
			case "turn-item.updated":
				if (
					payload.threadId !== this.id ||
					typeof payload.type !== "string" ||
					typeof payload.status !== "string" ||
					!Number.isSafeInteger(payload.ordinal)
				)
					return false;
				this.show(payload as thread$TurnItem);
				return true;
			case "run.created":
			case "run.updated": {
				if (
					typeof payload.status !== "string" ||
					!Number.isSafeInteger(payload.ordinal)
				)
					return false;
				const queued = this.runs.get(payload.id)?.status === "queued";
				this.runs.set(payload.id, payload as thread$Run);
				if (
					queued &&
					payload.status !== "queued" &&
					(payload.status !== "cancelled" || Boolean(payload.startedAt))
				) {
					for (const item of this.items.values()) {
						if (
							item.runId === payload.id &&
							knownItem(item, "user_message") &&
							item.inputIntent === "queued_turn"
						)
							this.show(item);
					}
				}
				return true;
			}
			case "run-attempt.created":
			case "run-attempt.updated":
				if (
					typeof payload.runId !== "string" ||
					typeof payload.rootNodeId !== "string" ||
					typeof payload.status !== "string"
				)
					return false;
				this.attempts.set(payload.id, payload as thread$RunAttempt);
				return true;
			case "runtime-request.updated":
				if (
					typeof payload.kind !== "string" ||
					typeof payload.status !== "string" ||
					!record(payload.responseCapability) ||
					typeof payload.responseCapability.type !== "string"
				)
					return false;
				this.requests.set(payload.id, payload as thread$RuntimeRequest);
				return true;
			case "thread.metadata-updated":
				if (payload.id !== this.id) return false;
				this.thread = payload as thread$AppThread;
				return true;
			default:
				return false;
		}
	}

	private snapshot(projection: thread$ThreadProjection) {
		this.thread = projection.thread;
		this.rows = projection.visibleTurnItems.slice();
		this.firstIndex = 1_000_000_000;
		this.runs.clear();
		this.items.clear();
		this.attempts.clear();
		this.requests.clear();
		for (const run of projection.runs) this.runs.set(run.id, run);
		for (const attempt of projection.attempts)
			this.attempts.set(attempt.id, attempt);
		for (const item of projection.turnItems) this.items.set(item.id, item);
		for (const request of projection.runtimeRequests)
			this.requests.set(request.id, request);
	}

	private show(item: thread$TurnItem) {
		this.items.set(item.id, item);
		const rows = this.rows;
		const known = rows.findIndex(
			(row) => row.sourceThreadId === this.id && row.sourceItemId === item.id,
		);
		if (known >= 0 && rows[known].item.ordinal === item.ordinal) {
			rows[known] = { ...rows[known], item };
		} else {
			if (known >= 0) rows.splice(known, 1);
			const index = rows.findIndex(
				(row) =>
					row.visibility === "local" &&
					(row.item.ordinal > item.ordinal ||
						(row.item.ordinal === item.ordinal && row.sourceItemId > item.id)),
			);
			rows.splice(index < 0 ? rows.length : index, 0, {
				position: 0,
				sourceThreadId: this.id,
				sourceItemId: item.id,
				visibility: "local",
				item,
			});
		}
	}

	prepend(cursor: string, revision: number, page: thread$ThreadHistoryPage) {
		if (this.cursor !== cursor || this.revision !== revision) return false;
		const known = new Set(this.rows.map(rowKey));
		const earlier = page.items.filter((row) => {
			const key = rowKey(row);
			if (known.has(key)) return false;
			known.add(key);
			return true;
		});
		this.rows = [...earlier, ...this.rows];
		this.firstIndex -= earlier.filter((row) => this.visible(row)).length;
		const next = more(page.nextCursor, page.hasMoreHistory);
		this.cursor = next === cursor ? null : next;
		return true;
	}
}

export function replyBlocked(
	connected: boolean,
	operate: boolean,
	closed: boolean,
	pending: boolean,
) {
	if (!operate) return "readOnly";
	if (!connected) return "notConnected";
	if (closed) return "closedThread";
	if (pending) return "answerFirst";
	return null;
}

export function canAnswer(request: thread$RuntimeRequest | undefined) {
	return (
		request?.status === "pending" && request.responseCapability.type === "live"
	);
}

export function commandId() {
	// getRandomValues also works on a server opened over plain HTTP on a LAN.
	const bytes = crypto.getRandomValues(new Uint8Array(16));
	bytes[6] = (bytes[6] & 15) | 64;
	bytes[8] = (bytes[8] & 63) | 128;
	const hex = Array.from(bytes, (byte) =>
		byte.toString(16).padStart(2, "0"),
	).join("");
	return [
		hex.slice(0, 8),
		hex.slice(8, 12),
		hex.slice(12, 16),
		hex.slice(16, 20),
		hex.slice(20),
	].join("-");
}

export function reply(
	threadId: string,
	text: string,
	running: boolean,
): Extract<command$Command, { type: "message.dispatch" }> {
	return {
		type: "message.dispatch",
		threadId,
		text,
		commandId: commandId(),
		messageId: commandId(),
		attachments: [],
		createdBy: "user",
		creationSource: "web",
		dispatchMode: {
			type: running ? "queue_after_active" : "start_immediately",
		},
		...(running ? {} : { deliveryIntent: "auto" }),
	};
}

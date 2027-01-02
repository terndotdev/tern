import { expect, test } from "vitest";
import type {
	thread$ProjectedTurnItem,
	thread$RuntimeRequest,
	thread$ThreadStreamItem,
	thread$TurnItem,
} from "./protocol/generated";
import {
	canAnswer,
	reply,
	replyBlocked,
	rowKey,
	ThreadProjection,
} from "./thread";

function item(id: string, ordinal: number, threadId = "t"): thread$TurnItem {
	return {
		id,
		ordinal,
		threadId,
		type: "assistant_message",
		text: id,
		messageId: id,
		status: "completed",
	};
}

function row(value: thread$TurnItem): thread$ProjectedTurnItem {
	return {
		sourceThreadId: value.threadId,
		sourceItemId: value.id,
		position: value.ordinal,
		item: value,
		visibility: value.threadId === "t" ? "local" : "inherited",
	};
}

function snapshot(
	rows: thread$ProjectedTurnItem[],
	cursor = "older",
): thread$ThreadStreamItem {
	return {
		kind: "snapshot",
		snapshotSequence: 12,
		historyCursor: cursor,
		hasMoreHistory: true,
		projection: {
			thread: { id: "t" },
			runs: [],
			attempts: [],
			runtimeRequests: [],
			messages: [],
			turnItems: rows.map((row) => row.item),
			visibleTurnItems: rows,
		},
	};
}

function update(
	sequence: number,
	type: string,
	payload: unknown,
	threadId = "t",
): thread$ThreadStreamItem {
	return { kind: "event", sequence, event: { threadId, type, payload } };
}

test("applies sparse live updates once and ignores other threads and malformed frames", () => {
	const thread = new ThreadProjection("t");
	thread.apply(snapshot([row(item("first", 1))]));
	thread.apply({ kind: "synchronized" });
	expect(thread.apply(update(15, "turn-item.updated", item("latest", 3)))).toBe(
		true,
	);
	expect(
		thread.apply(update(15, "turn-item.updated", item("duplicate", 4))),
	).toBe(false);
	expect(
		thread.apply(update(16, "turn-item.updated", item("wrong", 4), "other")),
	).toBe(false);
	expect(
		thread.apply(
			update(17, "turn-item.updated", {
				id: "invalid",
				type: "assistant_message",
			}),
		),
	).toBe(false);
	thread.apply(
		update(19, "turn-item.updated", { ...item("latest", 3), text: "streamed" }),
	);
	thread.apply(update(20, "turn-item.updated", item("middle", 2)));
	expect(thread.view().synchronized).toBe(true);
	expect(thread.view().rows.map(({ item }) => item)).toEqual([
		item("first", 1),
		item("middle", 2),
		{ ...item("latest", 3), text: "streamed" },
	]);
});

test("merges a page before live rows by source key and rejects a page from the previous snapshot", () => {
	const thread = new ThreadProjection("t");
	const recent = row(item("same-id", 11));
	const inherited = row(item("same-id", 11, "parent"));
	thread.apply(snapshot([recent]));
	const original = thread.view();
	thread.apply(update(16, "turn-item.updated", item("live", 12)));
	const page = {
		items: [inherited, inherited, recent],
		nextCursor: "oldest",
		hasMoreHistory: true,
	};
	expect(thread.prepend("older", original.revision, page)).toBe(true);
	expect(thread.view().rows.map(rowKey)).toEqual(
		[inherited, recent, row(item("live", 12))].map(rowKey),
	);
	expect(thread.view().firstIndex).toBe(original.firstIndex - 1);
	thread.apply(snapshot([recent], "oldest"));
	expect(thread.prepend("oldest", original.revision, page)).toBe(false);
	expect(thread.view().rows).toEqual([recent]);
});

test("hides runs that rolled back and reveals queued user input when its run starts", () => {
	const thread = new ThreadProjection("t");
	thread.apply(snapshot([]));
	const run = { id: "r", ordinal: 1, userMessageId: "message" };
	const queued = {
		id: "message",
		ordinal: 1,
		threadId: "t",
		runId: "r",
		type: "user_message",
		inputIntent: "queued_turn",
		text: "Here is the follow-up.",
		status: "completed",
	};
	thread.apply(update(13, "run.created", { ...run, status: "queued" }));
	thread.apply(update(14, "turn-item.updated", queued));
	expect(thread.view().rows).toEqual([]);
	thread.apply(update(15, "run.updated", { ...run, status: "running" }));
	expect(thread.view().rows[0].item).toEqual(queued);
	thread.apply(update(16, "run.updated", { ...run, status: "rolled_back" }));
	expect(thread.view().rows).toEqual([]);
});

test("blocks writes without scope, synchronization or an open thread and while a request waits", () => {
	expect(replyBlocked(false, false, false, false)).toBe("readOnly");
	expect(replyBlocked(false, true, false, false)).toBe("notConnected");
	expect(replyBlocked(true, true, true, false)).toBe("closedThread");
	expect(replyBlocked(true, true, false, true)).toBe("answerFirst");
	expect(replyBlocked(true, true, false, false)).toBeNull();
	expect(reply("t", "\nReply\n", false)).toMatchObject({
		type: "message.dispatch",
		text: "\nReply\n",
		createdBy: "user",
		creationSource: "web",
		dispatchMode: { type: "start_immediately" },
		deliveryIntent: "auto",
	});
	expect(reply("t", "Next", true).dispatchMode).toEqual({
		type: "queue_after_active",
	});
});

test("answers only pending live requests and follows their state from the stream", () => {
	const thread = new ThreadProjection("t");
	thread.apply(snapshot([]));
	const pending: thread$RuntimeRequest = {
		id: "r",
		kind: "command",
		status: "pending",
		responseCapability: { type: "live" },
	};
	thread.apply(update(14, "runtime-request.updated", pending));
	expect(canAnswer(thread.view().requests.get("r"))).toBe(true);
	expect(thread.view().pending).toBe(true);
	thread.apply(
		update(15, "runtime-request.updated", {
			...pending,
			responseCapability: { type: "not_resumable" },
		}),
	);
	expect(canAnswer(thread.view().requests.get("r"))).toBe(false);
	thread.apply(
		update(16, "runtime-request.updated", { ...pending, status: "resolved" }),
	);
	expect(thread.view().pending).toBe(false);
	expect(canAnswer(thread.view().requests.get("r"))).toBe(false);
});

test("a reply waits behind a run, and behind nothing once that is over", () => {
	const thread = new ThreadProjection("t");
	thread.apply(snapshot([]));
	const run = (sequence: number, status: string) =>
		thread.apply(
			update(sequence, "run.updated", { id: "r", ordinal: 1, status }),
		);
	expect(thread.view().running).toBe(false);
	for (const [at, status] of ["queued", "running", "waiting"].entries()) {
		run(20 + at, status);
		expect(thread.view().running, status).toBe(true);
	}
	for (const [at, status] of ["completed", "failed"].entries()) {
		run(30 + at, status);
		expect(thread.view().running, status).toBe(false);
	}
});

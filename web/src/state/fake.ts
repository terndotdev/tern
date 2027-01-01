import type {
	shell$ProjectShell as Project,
	shell$ShellStreamItem as ShellItem,
	shell$ThreadShell as Thread,
} from "../protocol/generated";

/** A project for this many threads, as a busy server has them. */
const perProject = 50;
const minute = 60_000;
const day = 24 * 60 * minute;
const names = ["Harbor", "north-star docs", "한글 프로젝트", "api gateway"];
const tasks = [
	"Fix the list's scroll jump",
	"Review the pull request",
	"설정 화면 문구 다듬기",
	"Port the parser to its own crate",
	"Find out why the build is slow",
];

const at = (time: number) => new Date(time).toISOString();

/** What a thread is at, which decides its place in the list and its mark. */
const states: ((now: number) => Partial<Thread>)[] = [
	(now) => ({
		status: "running",
		latestRunRequestedAt: at(now - 4 * minute),
		latestRunStartedAt: at(now - 3 * minute),
		latestRunCompletedAt: null,
	}),
	(now) => ({
		status: "running",
		pendingRuntimeRequest: {
			id: "request",
			kind: "command",
			createdAt: at(now - minute),
		},
	}),
	(now) => ({
		status: "running",
		pendingRuntimeRequest: {
			id: "question",
			kind: "user_input",
			createdAt: at(now - minute),
		},
	}),
	(now) => ({
		status: "completed",
		latestRunCompletedAt: at(now - 6 * minute),
		lastVisitedAt: at(now - 40 * minute),
		pullRequests: [171, 172].map((number) => ({
			host: "example.com",
			repository: "example/harbor",
			number,
			url: `https://example.com/example/harbor/pull/${number}`,
			source: number === 171 ? "agent" : "stack-dismissed",
			linkedAt: at(now - 30 * minute),
			snapshot: null,
		})),
	}),
	() => ({ status: "failed" }),
	(now) => ({
		status: "failed",
		lastErrorClass: "usage_limit",
		usageLimitResetAt: at(now + 60 * minute),
	}),
	() => ({ status: "waiting" }),
	(now) => ({
		pinnedAt: at(now - day),
		pinOrderKey: null,
	}),
	(now) => ({
		snoozedUntil: at(now + day),
		snoozedAt: at(now - 10 * minute),
	}),
	() => ({ status: "preparing" }),
];

/** Of a server in use, most threads are done and most of those settled. */
function stateOf(index: number, now: number): Partial<Thread> {
	if (index < 2 * states.length) return states[index % states.length](now);
	if (index % 4 === 0) return {};
	return {
		settledOverride: "settled",
		settledAt: at(now - index * minute),
	};
}

/**
 * A server with this many threads, each as large on the wire as a real one. The same arguments
 * give the same server.
 */
export function fakeServer(threads: number, now: number) {
	const projects: Project[] = [];
	for (let index = 0; index * perProject < Math.max(threads, 1); index++)
		projects.push({
			id: `project-${index}`,
			title: `${names[index % names.length]}${index < names.length ? "" : ` ${index}`}`,
			workspaceRoot: `/work/project-${index}`,
			createdAt: at(now - 90 * day),
			updatedAt: at(now - index * day),
		});
	const rows: Thread[] = [];
	for (let index = 0; index < threads; index++)
		rows.push(
			fakeThread(index, now, {
				projectId: projects[index % projects.length].id,
				...stateOf(index, now),
			}),
		);
	return { projects, threads: rows };
}

function fakeThread(
	index: number,
	now: number,
	state: Partial<Thread> & Pick<Thread, "projectId">,
): Thread {
	const id = `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
	const asked = at(now - 20 * minute - index * 37 * minute);
	const row = {
		createdBy: "user",
		creationSource: "web",
		id,
		title: `${tasks[index % tasks.length]} ${index + 1}`,
		providerInstanceId: index % 3 ? "claudeAgent" : "codex",
		modelSelection: {
			instanceId: index % 3 ? "claudeAgent" : "codex",
			model: "a-model",
		},
		runtimeMode: "approval-required",
		interactionMode: "default",
		branch: index % 2 ? `feat/branch-${index}` : null,
		worktreePath: null,
		pullRequests: [],
		lineage: {
			parentThreadId: null,
			relationshipToParent: null,
			rootThreadId: id,
		},
		activeProviderThreadId: `provider-thread:provider:claudeAgent:native-thread:${id}`,
		latestRunId: `run:thread:${id}:ordinal:1`,
		latestRunRequestedAt: asked,
		latestRunStartedAt: asked,
		latestRunCompletedAt: asked,
		status: "completed",
		lastError: null,
		latestVisibleMessage: {
			id: `message-${id}`,
			role: "assistant",
			text: "The change is in and the tests pass. ".repeat(20),
			updatedAt: asked,
		},
		latestUserMessageAt: asked,
		latestUserAuthoredMessageAt: asked,
		pendingBackgroundTasks: [],
		providerInstanceHistory: ["claudeAgent"],
		createdAt: at(now - 30 * day - index * minute),
		updatedAt: asked,
		lastVisitedAt: at(now - minute),
		...state,
	};
	return row;
}

/** The items a subscription to the shell begins with. */
export function beginning(
	server: ReturnType<typeof fakeServer>,
	sequence: number,
): ShellItem[] {
	return [
		{
			kind: "snapshot",
			snapshot: { schemaVersion: 2, snapshotSequence: sequence, ...server },
		},
		{ kind: "synchronized" },
	];
}

export const changes = ["in place", "to the top"] as const;
export type Change = (typeof changes)[number];

/**
 * The thread at `index` with the next of its states: one that stays where it is listed, as its
 * agent asks or goes on, or one that the user wrote in, which puts it first.
 */
export function changed(
	thread: Thread,
	change: Change,
	turn: number,
	now: number,
): Thread {
	if (change === "in place")
		return {
			...thread,
			title: `${thread.title.replace(/ \(.*\)$/, "")} (${turn})`,
			updatedAt: at(now),
		};
	return {
		...thread,
		latestUserAuthoredMessageAt: at(now),
		latestUserMessageAt: at(now),
		updatedAt: at(now),
	};
}

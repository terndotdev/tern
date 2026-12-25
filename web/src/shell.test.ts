import { expect, test } from "vitest";
import type {
	shell$ProjectShell,
	shell$ThreadShell,
} from "./protocol/generated";
import { activity, hasLiveRun, isUnread, Shell } from "./shell";

const date = "2026-12-01T00:00:00Z";
const project: shell$ProjectShell = {
	id: "p",
	title: "Demo",
	workspaceRoot: "/demo",
	createdAt: date,
	updatedAt: date,
};
const thread: shell$ThreadShell = {
	id: "t",
	projectId: project.id,
	title: "Initial",
	modelSelection: null,
	runtimeMode: "auto",
	interactionMode: "default",
	lineage: {},
	status: "idle",
	createdAt: date,
	updatedAt: date,
};

test("applies shell deltas in sequence and preserves rows on an identity refresh", () => {
	const shell = new Shell();
	shell.apply({
		kind: "snapshot",
		snapshot: {
			schemaVersion: 2,
			snapshotSequence: 5,
			projects: [project],
			threads: [thread],
		},
	});
	shell.apply({
		kind: "thread.updated",
		sequence: 9,
		location: "active",
		thread: { ...thread, title: "Current" },
	});
	expect(
		shell.apply({
			kind: "thread.removed",
			sequence: 8,
			location: "active",
			threadId: thread.id,
		}),
	).toBe(false);
	shell.apply({
		kind: "snapshot",
		resolvedRepositoryIdentityRoots: [project.workspaceRoot],
		snapshot: {
			schemaVersion: 2,
			snapshotSequence: 10,
			projects: [project],
			threads: [],
		},
	});
	expect(shell.groups().projects[0].threads.map(({ title }) => title)).toEqual([
		"Current",
	]);
	shell.apply({
		kind: "thread.updated",
		sequence: 10,
		location: "archive",
		thread,
	});
	expect(shell.groups().projects[0].threads).toHaveLength(0);
	shell.apply({ kind: "project.removed", sequence: 11, projectId: project.id });
	expect(shell.groups().projects).toHaveLength(0);
});

test("sorts by user activity and distinguishes approvals and unread completions", () => {
	const shell = new Shell();
	const earlier = {
		...thread,
		id: "later-created",
		createdAt: "2026-12-02T00:00:00Z",
	};
	const later = {
		...thread,
		latestUserAuthoredMessageAt: "2026-12-03T00:00:00Z",
	};
	shell.apply({
		kind: "snapshot",
		snapshot: {
			schemaVersion: 2,
			snapshotSequence: 1,
			projects: [project],
			threads: [earlier, later],
		},
	});
	expect(shell.groups().projects[0].threads).toEqual([later, earlier]);
	expect(
		activity({
			...thread,
			status: "running",
			pendingRuntimeRequest: { id: "r", kind: "approval", createdAt: date },
		}),
	).toBe("approval");
	const completed = {
		...thread,
		status: "completed",
		lastVisitedAt: date,
		latestRunCompletedAt: "2026-12-02T00:00:00Z",
	};
	expect(activity(completed)).toBe("done");
	expect(isUnread(completed)).toBe(true);
	expect(isUnread({ ...completed, status: "cancelled" })).toBe(false);
});

test("a completed thread waits on background work that wakes it", () => {
	const completed = {
		...thread,
		status: "completed",
		lastVisitedAt: date,
		latestRunCompletedAt: "2026-12-02T00:00:00Z",
	};
	const watch = {
		taskId: "pull-request-watch:github.com/o/r#1",
		kind: "monitor",
		awaited: true,
	};
	const build = { taskId: "build", kind: "command", awaited: true };
	const subagent = { taskId: "agent", kind: "subagent" };
	for (const task of [watch, build, subagent]) {
		const waiting = { ...completed, pendingBackgroundTasks: [task] };
		expect(activity(waiting)).toBe("waiting");
		// A reply starts at once: no run is there to queue behind.
		expect(hasLiveRun(waiting)).toBe(false);
		expect(activity({ ...waiting, status: "failed" })).toBe("failed");
		const shell = new Shell();
		shell.apply({
			kind: "snapshot",
			snapshot: {
				schemaVersion: 2,
				snapshotSequence: 1,
				projects: [project],
				threads: [waiting],
			},
		});
		expect(shell.groups().working).toEqual([waiting]);
	}
	const server = { taskId: "dev-server", kind: "command" };
	for (const pendingBackgroundTasks of [[], [server]]) {
		expect(activity({ ...completed, pendingBackgroundTasks })).toBe("done");
	}
});

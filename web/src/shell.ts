import type {
	shell$ProjectShell as Project,
	shell$ShellStreamItem as ShellItem,
	shell$ThreadShell as Thread,
} from "./protocol/generated";

export const shellMethod = "orchestration.subscribeShell";
export const fullShell = { requestCompletionMarker: true };

export class Shell {
	private sequence = -1;
	private projects = new Map<string, Project>();
	private threads = new Map<string, Thread>();

	apply(item: ShellItem) {
		switch (item.kind) {
			case "snapshot":
				if (!("snapshot" in item)) return false;
				if (item.resolvedRepositoryIdentityRoots) {
					for (const candidate of item.snapshot.projects) {
						const project = this.projects.get(candidate.id);
						if (
							project?.workspaceRoot === candidate.workspaceRoot &&
							(item.resolvedRepositoryIdentityRoots.includes(
								project.workspaceRoot,
							) ||
								(!project.repositoryIdentity && candidate.repositoryIdentity))
						) {
							this.projects.set(project.id, {
								...project,
								repositoryIdentity: candidate.repositoryIdentity,
							});
						}
					}
				} else {
					this.sequence = item.snapshot.snapshotSequence;
					this.projects = new Map(
						item.snapshot.projects.map((project) => [project.id, project]),
					);
					this.threads = new Map(
						item.snapshot.threads.map((thread) => [thread.id, thread]),
					);
				}
				return true;
			case "project.updated":
				if ("project" in item && this.advance(item.sequence)) {
					this.projects.set(item.project.id, item.project);
					return true;
				}
				break;
			case "project.removed":
				if ("projectId" in item && this.advance(item.sequence)) {
					this.projects.delete(item.projectId);
					for (const [id, thread] of this.threads) {
						if (thread.projectId === item.projectId) this.threads.delete(id);
					}
					return true;
				}
				break;
			case "thread.updated":
				if ("thread" in item && this.advance(item.sequence)) {
					if (item.location === "active")
						this.threads.set(item.thread.id, item.thread);
					else this.threads.delete(item.thread.id);
					return true;
				}
				break;
			case "thread.removed":
				if ("threadId" in item && this.advance(item.sequence)) {
					this.threads.delete(item.threadId);
					return true;
				}
				break;
		}
		return false;
	}

	private advance(sequence: number) {
		if (this.sequence < 0 || sequence <= this.sequence) return false;
		this.sequence = sequence;
		return true;
	}

	groups() {
		const groups = new Map<string, ProjectGroup>();
		const projectGroups = new Map<string, ProjectGroup>();
		const threadsByGroup = new Map<ProjectGroup, Thread[]>();
		for (const project of this.projects.values()) {
			if (project.archivedAt) continue;
			const folder = folderKey(project.workspaceRoot);
			const identity = project.repositoryIdentity;
			const repository =
				identity?.origin?.canonicalKey ?? identity?.canonicalKey;
			const key = repository?.trim()
				? `repository:${repository}`
				: `folder:${folder}`;
			const group = groups.get(key) ?? { key, project, threads: [], newest: 0 };
			if (!groups.has(key) || (isRoot(project) && !isRoot(group.project)))
				group.project = project;
			group.newest = Math.max(
				group.newest,
				time(project.updatedAt, project.createdAt),
			);
			groups.set(key, group);
			projectGroups.set(project.id, group);
		}
		const working: Thread[] = [];
		const pinned: Thread[] = [];
		const settled: Thread[] = [];
		const snoozed: Thread[] = [];
		for (const thread of this.threads.values()) {
			const group = projectGroups.get(thread.projectId);
			if (!group || !listed(thread)) continue;
			const all = threadsByGroup.get(group) ?? [];
			all.push(thread);
			threadsByGroup.set(group, all);
			if (isSnoozed(thread)) snoozed.push(thread);
			else if (thread.settledOverride === "settled") settled.push(thread);
			else if (thread.pinnedAt) pinned.push(thread);
			else if (["running", "waiting"].includes(activity(thread)))
				working.push(thread);
			else group.threads.push(thread);
		}
		for (const group of groups.values()) {
			const all = threadsByGroup.get(group);
			if (all?.length)
				group.newest = all.reduce(
					(latest, thread) => Math.max(latest, threadTime(thread)),
					0,
				);
			group.threads.sort(byRecentThread);
		}
		const projects = [...groups.values()].sort(
			(a, b) =>
				b.newest - a.newest ||
				compare(a.project.title.toLowerCase(), b.project.title.toLowerCase()) ||
				compare(a.key, b.key),
		);
		pinned.sort((a, b) => {
			if (a.pinOrderKey != null && b.pinOrderKey != null) {
				return compare(a.pinOrderKey, b.pinOrderKey) || compare(a.id, b.id);
			}
			if (a.pinOrderKey != null) return -1;
			if (b.pinOrderKey != null) return 1;
			return time(b.createdAt) - time(a.createdAt) || compare(a.id, b.id);
		});
		settled.sort(
			(a, b) =>
				time(b.settledAt) - time(a.settledAt) ||
				time(b.updatedAt) - time(a.updatedAt),
		);
		snoozed.sort(
			(a, b) =>
				time(a.snoozedUntil) - time(b.snoozedUntil) ||
				time(b.updatedAt) - time(a.updatedAt),
		);
		working.sort((a, b) => workTime(b) - workTime(a) || compare(a.id, b.id));
		return { projects, working, pinned, settled, snoozed };
	}
}

type ProjectGroup = {
	key: string;
	project: Project;
	threads: Thread[];
	newest: number;
};
export type ShellRows = ReturnType<Shell["groups"]>;

function folderKey(folder: string) {
	const trimmed = folder.trim();
	return trimmed.replace(/\/+$/, "") || (trimmed.startsWith("/") ? "/" : "");
}

function isRoot(project: Project) {
	const root = project.repositoryIdentity?.rootPath;
	return Boolean(root && folderKey(root) === folderKey(project.workspaceRoot));
}

function listed(thread: Thread) {
	const { lineage } = thread;
	return (
		!thread.archivedAt &&
		!thread.deletedAt &&
		lineage.relationshipToParent !== "subagent" &&
		!lineage.sideChat &&
		!lineage.workflowStep
	);
}

function isSnoozed(thread: Thread) {
	if (time(thread.snoozedUntil) <= Date.now()) return false;
	const snoozed = time(thread.snoozedAt);
	const afterSnooze = (value: string | null | undefined) =>
		!snoozed || !time(value) || time(value) > snoozed;
	const request = thread.pendingRuntimeRequest;
	if (
		request &&
		(request.kind !== "user_input" || afterSnooze(request.createdAt))
	)
		return false;
	return (
		thread.status !== "failed" || !afterSnooze(thread.latestRunCompletedAt)
	);
}

function time(...values: (string | null | undefined)[]) {
	for (const value of values) {
		const time = value && Date.parse(value);
		if (typeof time === "number" && Number.isFinite(time)) return time;
	}
	return 0;
}

function workTime(thread: Thread) {
	return Math.max(
		time(thread.latestUserAuthoredMessageAt ?? thread.latestRunRequestedAt),
		time(thread.createdAt),
	);
}

function threadTime(thread: Thread) {
	return time(
		thread.latestUserAuthoredMessageAt,
		thread.latestUserMessageAt,
		thread.createdAt,
		thread.updatedAt,
	);
}

function compare(a: string, b: string) {
	return a < b ? -1 : a > b ? 1 : 0;
}

function byRecentThread(a: Thread, b: Thread) {
	return threadTime(b) - threadTime(a) || compare(a.id, b.id);
}

export function isUnread(thread: Thread) {
	return Boolean(
		thread.lastVisitedAt &&
			thread.latestRunCompletedAt &&
			thread.latestRunCompletedAt > thread.lastVisitedAt &&
			thread.status !== "interrupted" &&
			thread.status !== "cancelled",
	);
}

export function hasLiveRun(thread: Thread) {
	return ["queued", "preparing", "starting", "running", "waiting"].includes(
		thread.status,
	);
}

/** The rule of `waits_on_background_work` in crates/core/src/shell.rs. */
function waitsOnBackgroundWork(thread: Thread) {
	return (
		thread.status !== "failed" &&
		(thread.pendingBackgroundTasks ?? []).some(
			(task) => task.awaited || task.kind === "subagent",
		)
	);
}

export function activity(thread: Thread) {
	if (thread.pendingRuntimeRequest) {
		return thread.pendingRuntimeRequest.kind === "user_input"
			? "needsInput"
			: "approval";
	}
	if (thread.status === "waiting" || waitsOnBackgroundWork(thread))
		return "waiting";
	if (hasLiveRun(thread)) return "running";
	if (thread.status === "failed") return "failed";
	if (thread.status === "completed" || thread.settledOverride === "settled")
		return "done";
	return "idle";
}

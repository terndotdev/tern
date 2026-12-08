// The Git half of a thread launch's workspace preparation, as upstream's
// `ThreadLaunchService` runs it (`checkWorktreeBase`, `prepareInBackground`,
// `worktreeFallbackBase`). Rust keeps every write: it asks for each step here
// and records what comes back (`crates/server-threads/src/threads/workspace.rs`).
//
// What it leaves out: task folders (a worktree for a project that tracks other
// folders), which Rust refuses before it asks, and the setup tracker that feeds
// `subscribeWorktreeSetup`, which tern does not call.

import { ModelSelection, ProjectId } from "@t3tools/contracts";
import {
  buildTemporaryWorktreeBranchName,
  flattenTemporaryWorktreeBranchName,
  formatGeneratedBranchName,
  isTemporaryWorktreeBranch,
} from "@t3tools/shared/git";
import { resolveProjectSettings } from "@t3tools/shared/projectSettings";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";

import * as GitWorkflowService from "#upstream/apps/server/src/git/GitWorkflowService.ts";
import * as ThreadLaunch from "#upstream/apps/server/src/orchestration-v2/ThreadLaunchService.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as TextGeneration from "#upstream/apps/server/src/textGeneration/TextGeneration.ts";

import { ErrorCode, RpcError } from "./protocol.ts";

// The agent waits for its branch name; a rate-limited provider would hold it for minutes.
const BRANCH_NAME_TIMEOUT = "20 seconds";

interface Strategy {
  readonly type: "root" | "existing_worktree" | "worktree";
  readonly baseRef?: string;
  readonly branch?: string;
  readonly startFromOrigin?: boolean;
  readonly worktreePath?: string;
}

interface Project {
  readonly id: string;
  readonly title: string;
  readonly workspaceRoot: string;
}

const text = (value: unknown) => (typeof value === "string" ? value : String(value ?? ""));

const message = (error: unknown) =>
  error instanceof Error ? error.message : typeof error === "string" ? error : String(error);

/** What failed, as `ThreadLaunchError`'s cause carries it: its tag, message and own fields. */
const describe = (error: unknown): Record<string, unknown> => {
  if (error !== null && typeof error === "object") {
    const fields: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(error)) {
      if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
        fields[key] = value;
      }
    }
    return { ...fields, name: (error as { _tag?: string })._tag ?? (error as Error).name, message: message(error) };
  }
  return { message: message(error) };
};

type Answer<A> = { readonly exit: string; readonly value?: A; readonly error?: unknown };

/** Runs `effect`, answering `{exit: "success", value}` or `{exit: "failure", error}`. */
const answer = <A>(effect: Effect.Effect<A, unknown, any>) =>
  Effect.exit(effect).pipe(
    Effect.flatMap((exit): Effect.Effect<Answer<A>> => {
      if (Exit.isSuccess(exit)) return Effect.succeed({ exit: "success", value: exit.value });
      const error = Exit.findErrorOption(exit);
      if (Option.isSome(error)) return Effect.succeed({ exit: "failure", error: describe(error.value) });
      if (Cause.hasInterruptsOnly(exit.cause)) return Effect.interrupt;
      return Effect.succeed({ exit: "failure", error: { message: Cause.pretty(exit.cause) } });
    }),
  );

const decodeProject = (fields: Record<string, unknown>): Project => {
  const project = fields.project as Record<string, unknown> | undefined;
  if (project === undefined || project === null) {
    throw new RpcError(ErrorCode.invalidParams, "workspace: no project");
  }
  return { id: text(project.id), title: text(project.title), workspaceRoot: text(project.workspaceRoot) };
};

const strategyOf = (fields: Record<string, unknown>) => fields.strategy as Strategy;

const encodeDefect = Schema.encodeUnknownEffect(Schema.toCodecJson(Schema.Defect()));

/**
 * A launch error of the check: its message and the error as `OrchestrationV2ThreadLaunchError`
 * carries it in `cause`, which Rust wraps as `ws.ts` does, and the error itself (`tagged`).
 */
const checkError = (error: Error) =>
  encodeDefect(error).pipe(
    Effect.map((cause) => ({ error: { message: error.message, cause, tagged: taggedFields(error) } })),
  );

/**
 * The check error's own fields with its tag, which an agent's launch answers with as upstream's
 * `checkWorktreeBase` fails (`threads.checkWorktreeBase`).
 */
const taggedFields = (error: Error) => {
  const fields: Record<string, unknown> = { _tag: (error as { _tag?: string })._tag };
  for (const [key, value] of Object.entries(error)) {
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      fields[key] = value;
    }
  }
  return { ...fields, message: error.message };
};

/** `ThreadLaunchService.checkWorktreeBase` for a project that is one repository. */
const checkWorktreeBase = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const project = decodeProject(fields);
    const strategy = strategyOf(fields);
    if (strategy.type !== "worktree" || strategy.baseRef === undefined) return null;
    const git = yield* GitWorkflowService.GitWorkflowService;
    const cwd = project.workspaceRoot;
    const { baseRef, branch } = strategy;
    const [repositoryRoot, hasBaseCommit, localBranches] = yield* Effect.all(
      [
        git.repositoryRoot(cwd).pipe(Effect.orElseSucceed(() => undefined)),
        baseRef.startsWith(":")
          ? Effect.succeed(true)
          : git
              .hasCommit({ cwd, refName: baseRef === "-" ? "@{-1}" : baseRef })
              .pipe(Effect.orElseSucceed(() => true)),
        branch !== undefined
          ? git.listLocalBranchNames(cwd).pipe(Effect.orElseSucceed((): ReadonlyArray<string> => []))
          : Effect.succeed<ReadonlyArray<string>>([]),
      ],
      { concurrency: "unbounded" },
    );
    if (repositoryRoot === null) {
      return yield* checkError(
        new ThreadLaunch.ThreadLaunchNotRepositoryError({
          projectId: ProjectId.make(project.id),
          projectTitle: project.title,
          workspaceRoot: cwd,
        }),
      );
    }
    const baseResolves =
      hasBaseCommit ||
      (yield* Effect.gen(function* () {
        if (strategy.startFromOrigin === true) {
          const remote = yield* git.resolveWorktreeBaseRemote({ cwd, refName: baseRef });
          if (remote !== null && (yield* git.fetchWorktreeBaseCommit({ cwd, refName: baseRef, remote })) !== null)
            return true;
        }
        if (yield* git.hasRefNamed({ cwd, refName: baseRef })) return true;
        return !(yield* git.hasCommit({ cwd, refName: "HEAD" }));
      }).pipe(Effect.orElseSucceed(() => true)));
    if (!baseResolves) {
      return yield* checkError(
        new ThreadLaunch.ThreadLaunchBaseRefError({
          projectId: ProjectId.make(project.id),
          projectTitle: project.title,
          workspaceRoot: cwd,
          baseRef,
        }),
      );
    }
    if (branch === undefined) return null;
    if (localBranches.includes(branch)) {
      return yield* checkError(
        new ThreadLaunch.ThreadLaunchBranchExistsError({
          projectId: ProjectId.make(project.id),
          projectTitle: project.title,
          branch,
        }),
      );
    }
    if (isTemporaryWorktreeBranch(branch)) return null;
    const conflictingBranch = localBranches.find(
      (existing) => existing.startsWith(`${branch}/`) || branch.startsWith(`${existing}/`),
    );
    if (conflictingBranch !== undefined) {
      return yield* checkError(
        new ThreadLaunch.ThreadLaunchBranchConflictError({
          projectId: ProjectId.make(project.id),
          projectTitle: project.title,
          branch,
          conflictingBranch,
        }),
      );
    }
    return null;
  });

/** `worktreeFallbackBase`: the remote's default branch, then the checkout, then `HEAD`. */
const worktreeFallbackBase = (cwd: string, remoteName: string | null) =>
  Effect.gen(function* () {
    const git = yield* GitWorkflowService.GitWorkflowService;
    if (remoteName !== null) {
      const defaultBranch = yield* git.resolveDefaultBranchName(cwd, remoteName);
      if (defaultBranch !== null) {
        const remoteBase = yield* git
          .fetchWorktreeBaseCommit({
            cwd,
            refName: defaultBranch,
            remote: { remoteName, branchName: defaultBranch },
          })
          .pipe(
            Effect.map((base) => ({ fetchFailed: false as const, base })),
            Effect.orElseSucceed(() => ({ fetchFailed: true as const, base: null })),
          );
        if (remoteBase.base !== null) {
          return {
            startRef: remoteBase.base.commitSha,
            baseRefName: `refs/remotes/${remoteBase.base.remoteRefName}`,
          };
        }
        if (remoteBase.fetchFailed) {
          const trackingRef = `refs/remotes/${remoteName}/${defaultBranch}`;
          if (yield* git.hasCommit({ cwd, refName: trackingRef })) {
            return { startRef: trackingRef, baseRefName: trackingRef };
          }
        }
      }
    }
    const currentBranch = yield* git.currentBranch(cwd);
    if (currentBranch !== null) return { startRef: currentBranch, baseRefName: currentBranch };
    return (yield* git.hasCommit({ cwd, refName: "HEAD" })) ? { startRef: "HEAD", baseRefName: "HEAD" } : null;
  });

/**
 * `workspace.createWorktree`: the branch a new worktree starts on (a temporary name unless the
 * launch named one, static when the settings say so), the base fetched from its remote when the
 * launch starts from origin, a fallback base when the recorded one is gone, and the worktree.
 * Answers `{worktreePath, branch, temporary}`.
 */
const createWorktree = (fields: Record<string, unknown>) =>
  answer(
    Effect.gen(function* () {
      const project = decodeProject(fields);
      const strategy = strategyOf(fields);
      const baseRef = text(strategy.baseRef);
      const git = yield* GitWorkflowService.GitWorkflowService;
      const settingsService = yield* ServerSettings.ServerSettingsService;
      const cwd = project.workspaceRoot;
      const temporary = strategy.branch === undefined;
      let branch: string;
      if (temporary) {
        const uuid = crypto.randomUUID();
        branch = buildTemporaryWorktreeBranchName(() => uuid.replaceAll("-", ""));
        const settings = yield* settingsService.getSettings.pipe(
          Effect.map((settings) => resolveProjectSettings(settings, ProjectId.make(project.id)).settings),
          Effect.orElseSucceed(() => null),
        );
        if (settings?.branchNamingMode === "static") {
          branch = formatGeneratedBranchName(branch.slice(-8), {
            mode: "static",
            prefix: settings.branchNamePrefix,
            instructions: "",
          });
        }
      } else {
        branch = strategy.branch!;
      }
      let startRef = baseRef;
      let baseRefName = baseRef;
      const remote =
        strategy.startFromOrigin === true
          ? yield* git.resolveWorktreeBaseRemote({ cwd, refName: baseRef })
          : null;
      let fetchedBase = false;
      if (remote !== null) {
        const remoteBase = yield* git.fetchWorktreeBaseCommit({ cwd, refName: baseRef, remote });
        if (remoteBase !== null) {
          startRef = remoteBase.commitSha;
          baseRefName = `refs/remotes/${remoteBase.remoteRefName}`;
          fetchedBase = true;
        }
      }
      const recordedBaseResolves =
        fetchedBase ||
        startRef.startsWith(":") ||
        (yield* git.hasCommit({ cwd, refName: startRef === "-" ? "@{-1}" : startRef }));
      if (!recordedBaseResolves) {
        const remoteName =
          remote?.remoteName ?? (yield* git.resolvePrimaryRemoteName(cwd).pipe(Effect.orElseSucceed(() => null)));
        const fallback = yield* worktreeFallbackBase(cwd, remoteName).pipe(Effect.orElseSucceed(() => null));
        if (fallback !== null) {
          startRef = fallback.startRef;
          baseRefName = fallback.baseRefName;
        }
      }
      if (temporary || isTemporaryWorktreeBranch(branch)) {
        const parts = branch.split("/");
        for (let depth = 1; depth < parts.length; depth++) {
          if (yield* git.hasCommit({ cwd, refName: `refs/heads/${parts.slice(0, depth).join("/")}` })) {
            branch = temporary ? branch.replaceAll("/", "-") : flattenTemporaryWorktreeBranchName(branch);
            break;
          }
        }
      }
      const created = yield* git
        .createWorktree({ cwd, refName: startRef, newRefName: branch, baseRefName, path: null })
        .pipe(
          Effect.catchIf(
            (error) => error.reason === "ref_not_found",
            (cause) =>
              Effect.fail(
                new ThreadLaunch.ThreadLaunchBaseRefError({
                  projectId: ProjectId.make(project.id),
                  projectTitle: project.title,
                  workspaceRoot: cwd,
                  baseRef,
                  cause,
                }),
              ),
          ),
        );
      return { worktreePath: created.worktree.path, branch: created.worktree.refName, temporary };
    }),
  );

/** `git.currentBranch`, or `null` outside Git or on a detached head. */
const currentBranch = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const git = yield* GitWorkflowService.GitWorkflowService;
    return yield* git.currentBranch(text(fields.cwd)).pipe(Effect.orElseSucceed(() => null));
  });

/**
 * `workspace.renameBranch`: a branch name generated from the first message in `generationCwd`
 * (`generateBranchNameFor`, at most 20 seconds), then the branch of the worktree at `cwd`
 * renamed to it. Answers `{branch}`, the name it got.
 */
const renameBranch = (fields: Record<string, unknown>) =>
  answer(
    Effect.gen(function* () {
      const projectId = ProjectId.make(text(fields.projectId));
      const cwd = text(fields.cwd);
      const initial = fields.message as { readonly text: string; readonly attachments: ReadonlyArray<never> };
      const settingsService = yield* ServerSettings.ServerSettingsService;
      const textGeneration = yield* TextGeneration.TextGeneration;
      const git = yield* GitWorkflowService.GitWorkflowService;
      const settings = resolveProjectSettings(yield* settingsService.getSettings, projectId).settings;
      const modelSelection =
        settings.sourceControlWriterModelSelection === null
          ? settings.textGenerationModelSelection
          : ServerSettings.resolveSourceControlWriterModelSelection(
              settings,
              yield* (yield* ProviderRegistry.ProviderRegistry).getProviders,
              projectId,
            );
      const generated = yield* textGeneration
        .generateBranchName({
          naming: {
            mode: settings.branchNamingMode,
            prefix: settings.branchNamePrefix,
            instructions: settings.branchNameInstructions,
          },
          cwd: typeof fields.generationCwd === "string" ? fields.generationCwd : cwd,
          message: initial.text,
          attachments: initial.attachments,
          modelSelection: modelSelection as ModelSelection,
          projectId,
        })
        .pipe(
          Effect.timeoutOrElse({
            duration: BRANCH_NAME_TIMEOUT,
            orElse: () => Effect.fail(new Error(`Timed out after ${BRANCH_NAME_TIMEOUT}.`)),
          }),
        );
      return yield* git.renameBranch({
        cwd,
        oldBranch: text(fields.oldBranch),
        newBranch: generated.branch,
        ...(settings.branchNamingMode === "custom" ? { exactName: true } : {}),
      });
    }),
  );

/** `workspace.removeWorktree`: an abandoned worktree removed, then its branch. */
const removeWorktree = (fields: Record<string, unknown>) =>
  answer(
    Effect.gen(function* () {
      const git = yield* GitWorkflowService.GitWorkflowService;
      const cwd = text(fields.cwd);
      yield* git.removeWorktree({ cwd, path: text(fields.path), force: true });
      if (typeof fields.branch === "string") {
        yield* git
          .deleteLocalBranch({ cwd, refName: fields.branch, force: true })
          .pipe(Effect.ignoreCause({ log: true }));
      }
      return null;
    }),
  );

export const workspaceMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  "workspace.checkWorktreeBase": checkWorktreeBase,
  "workspace.createWorktree": createWorktree,
  "workspace.currentBranch": currentBranch,
  "workspace.renameBranch": renameBranch,
  "workspace.removeWorktree": removeWorktree,
};

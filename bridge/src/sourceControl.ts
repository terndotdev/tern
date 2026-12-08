// Upstream's source control providers (GitHub through `gh`, GitLab through
// `glab`, Forgejo through its signed-in login, and the rest), with the parts of
// upstream's server that read pull requests through them: `GitManager`'s
// status lookup and `resolvePullRequest`, `GitWorkflowService`, and
// `PullRequestService`'s checks. The layer graph follows `server.ts` in
// upstream's server. It runs in its own runtime, built on the first request,
// so a bridge that only runs turns never loads it.
//
// It also runs the Git actions (`git.runStackedAction` and
// `git.preparePullRequestThread`) as `ws.ts` runs them, with the link to the
// thread and the pull request refresh after a push.
//
// What it does not get from upstream's server: settings come from Rust (the
// feed), with secret references resolved by upstream's secret providers,
// project shells, the thread and project reads `GitManager` makes and the
// commands it dispatches are asked of Rust, which keeps every write, text
// generation runs on the main runtime's provider instances, with Claude and
// Codex run in Rust (`textGeneration.ts`), and setup scripts run in the main runtime's
// terminals (`workspace.ts`).

import * as NodeOs from "node:os";
import * as NodePath from "node:path";

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  CommandId,
  OrchestrationProjectShell,
  OrchestrationV2Run,
  OrchestrationV2ThreadProjection,
  ProjectId,
  PullRequestActivity,
  PullRequestDetail,
  PullRequestStack,
  PullRequestSummary,
  PullRequestThreadCommentsResult,
  RepositoryIdentity,
  ThreadId,
  ThreadLinkedPullRequest,
  ThreadPullRequestLink,
  VcsStatusRemoteResult,
  WsRpcGroup,
} from "@t3tools/contracts";
import { canonicalizeGitCafePullRequestUrl } from "@t3tools/source-control-definitions/registry";
import * as SecretResolverCore from "@t3tools/secret-provider-core/server/SecretResolver";
import * as FeatureFlags from "@t3tools/shared/FeatureFlags";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as SourceControlHost from "@t3tools/source-control-core/server/SourceControlHost";
import * as SourceControlRateLimit from "@t3tools/source-control-core/server/SourceControlRateLimit";
import * as Cause from "effect/Cause";
import * as Context from "effect/Context";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Queue from "effect/Queue";
import * as Schema from "effect/Schema";
import * as Stream from "effect/Stream";
import { FetchHttpClient } from "effect/http";

import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as GitManager from "#upstream/apps/server/src/git/GitManager.ts";
import * as GitWorkflowService from "#upstream/apps/server/src/git/GitWorkflowService.ts";
import { linkCreatedPullRequest } from "#upstream/apps/server/src/git/linkCreatedPullRequest.ts";
import { refreshPushedPullRequests } from "#upstream/apps/server/src/git/refreshPushedPullRequests.ts";
import * as Orchestrator from "#upstream/apps/server/src/orchestration-v2/Orchestrator.ts";
import * as ProjectionStore from "#upstream/apps/server/src/orchestration-v2/ProjectionStore.ts";
import * as ProjectStore from "#upstream/apps/server/src/orchestration-v2/ProjectStore.ts";
import * as PullRequestFilesViewed from "#upstream/apps/server/src/persistence/PullRequestFilesViewed.ts";
import * as ProcessRunner from "#upstream/apps/server/src/processRunner.ts";
import * as ProjectService from "#upstream/apps/server/src/project/ProjectService.ts";
import * as ProjectSetupScriptRunner from "#upstream/apps/server/src/project/ProjectSetupScriptRunner.ts";
import * as RepositoryIdentityResolver from "#upstream/apps/server/src/project/RepositoryIdentityResolver.ts";
import * as ProviderInstallationGate from "#upstream/apps/server/src/provider/ProviderInstallationGate.ts";
import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as PullRequestProviderRegistry from "#upstream/apps/server/src/pullRequest/PullRequestProviderRegistry.ts";
import * as PullRequestReadCache from "#upstream/apps/server/src/pullRequest/PullRequestReadCache.ts";
import * as PullRequestService from "#upstream/apps/server/src/pullRequest/PullRequestService.ts";
import * as SecretResolver from "#upstream/apps/server/src/secrets/SecretResolver.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as BuiltInDrivers from "#upstream/apps/server/src/sourceControl/builtInDrivers.ts";
import { BUILT_IN_SOURCE_CONTROL_DRIVER_LIST } from "#upstream/apps/server/src/sourceControl/sourceControlDefinitions.ts";
import { resolveSourceControlHostSecrets } from "#upstream/apps/server/src/sourceControl/sourceControlHostSecrets.ts";
import {
  legacyThreadPullRequestKey,
  normalizeThreadPullRequestKey,
  threadPullRequestKeysEqual,
  threadPullRequestsOf,
  visibleThreadPullRequests,
} from "#upstream/apps/server/src/sourceControl/threadPullRequests.ts";
import * as SourceControlProviderRegistry from "#upstream/apps/server/src/sourceControl/SourceControlProviderRegistry.ts";
import * as GitVcsDriver from "#upstream/apps/server/src/vcs/GitVcsDriver.ts";
import * as VcsDriverRegistry from "#upstream/apps/server/src/vcs/VcsDriverRegistry.ts";
import * as VcsProcess from "#upstream/apps/server/src/vcs/VcsProcess.ts";
import * as VcsProjectConfig from "#upstream/apps/server/src/vcs/VcsProjectConfig.ts";

import { type AskServer, type HostInput, type SettingsFeed, settingsLayer } from "./host.ts";
import { makeTextGenerationLayer } from "./textGeneration.ts";
import { ErrorCode, RpcError } from "./protocol.ts";

/** `ServerSourceControlHost.layer`, with secret references resolved by upstream's secret providers. */
const sourceControlHostLayer = Layer.effect(
  SourceControlHost.SourceControlHost,
  Effect.gen(function* () {
    const serverSettings = yield* ServerSettings.ServerSettingsService;
    const process = yield* VcsProcess.VcsProcess;
    const git = yield* GitVcsDriver.GitVcsDriver;
    const vcsRegistry = yield* VcsDriverRegistry.VcsDriverRegistry;
    const secrets = yield* SecretResolverCore.SecretResolver;
    return SourceControlHost.SourceControlHost.of({
      settings: {
        get: serverSettings.getSettings,
        getWithSecrets: (kind) =>
          serverSettings.getSettings.pipe(
            Effect.flatMap((settings) =>
              resolveSourceControlHostSecrets(secrets, settings.sourceControlHosts, kind).pipe(
                Effect.map((sourceControlHosts) =>
                  sourceControlHosts === settings.sourceControlHosts
                    ? settings
                    : { ...settings, sourceControlHosts },
                ),
              ),
            ),
          ),
        update: serverSettings.updateSettings,
      },
      process: { run: process.run },
      git: {
        execute: git.execute,
        resolveCommit: git.resolveCommit,
        remotes: (cwd) =>
          vcsRegistry.resolve({ cwd }).pipe(Effect.map((handle) => handle.driver.listRemotes(cwd))),
        readConfigValue: git.readConfigValue,
        resolvePrimaryRemoteName: git.resolvePrimaryRemoteName,
        ensureRemote: git.ensureRemote,
        listLocalBranchNames: git.listLocalBranchNames,
        fetchRemoteBranch: git.fetchRemoteBranch,
        fetchRemoteTrackingBranch: git.fetchRemoteTrackingBranch,
        setBranchUpstream: git.setBranchUpstream,
        createBranch: git.createBranch,
        writeConfigValue: git.writeConfigValue,
        switchRef: git.switchRef,
      },
    });
  }),
).pipe(
  Layer.provide(SecretResolver.layer),
);

/** `builtInDrivers.ts`'s `SourceControlDrivers`, on the host above. */
const driversLayer = Layer.effect(
  BuiltInDrivers.SourceControlDrivers,
  Effect.gen(function* () {
    const flags = yield* FeatureFlags.FeatureFlags;
    const drivers = BUILT_IN_SOURCE_CONTROL_DRIVER_LIST.filter(
      (driver) => driver.kind !== "tanstack-source" || flags.tanstackSource,
    );
    return yield* Effect.forEach(drivers, (driver) =>
      driver.make.pipe(Effect.map((instance) => ({ driver, instance }))),
    );
  }),
).pipe(
  Layer.provideMerge(sourceControlHostLayer),
  Layer.provideMerge(SourceControlRateLimit.layer),
);

/** `layerRepositoryIdentityResolver` in upstream's `server.ts`. */
const refineIdentity = Effect.fn("tern.refineRepositoryIdentity")(function* (
  identity: RepositoryIdentity,
) {
  const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
  for (const { kind } of BUILT_IN_SOURCE_CONTROL_DRIVER_LIST) {
    const provider = yield* registry.get(kind);
    if (provider.refineRepositoryIdentity === undefined) continue;
    const refined = yield* provider.refineRepositoryIdentity({
      identity,
      resolveContext: (input) =>
        registry.resolveHandle(input).pipe(Effect.map((handle) => handle.context)),
    });
    if (refined !== identity) return refined;
  }
  return identity;
});

const identityResolverLayer = Layer.effect(
  RepositoryIdentityResolver.RepositoryIdentityResolver,
  Effect.gen(function* () {
    const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
    return yield* RepositoryIdentityResolver.make({
      refine: (identity: RepositoryIdentity) =>
        refineIdentity(identity).pipe(
          Effect.provideService(SourceControlProviderRegistry.SourceControlProviderRegistry, registry),
        ),
    });
  }),
).pipe(Layer.provide(ProcessRunner.layer));

const decodeShells = Schema.decodeUnknownEffect(
  Schema.toCodecJson(Schema.Array(OrchestrationProjectShell)),
);

/** The project shells Rust keeps, all of them or the ones named. */
const projectShells = (ask: AskServer, projectIds: ReadonlyArray<ProjectId> | undefined) =>
  Effect.tryPromise({
    try: () => ask("projects.shells", projectIds === undefined ? {} : { projectIds }),
    catch: (cause) => cause,
  }).pipe(Effect.flatMap(decodeShells));

/** `ProjectService`'s shell reads, asked of Rust, which keeps the projects. */
const projectsLayer = (ask: AskServer) => {
  const shells = (projectIds: ReadonlyArray<ProjectId> | undefined) =>
    projectShells(ask, projectIds).pipe(
      Effect.mapError(
        (cause) => new ProjectService.ProjectOperationError({ operation: "list-projects", cause }),
      ),
    );
  return Layer.succeed(ProjectService.ProjectService, {
    getShell: (projectId: ProjectId) =>
      shells([projectId]).pipe(Effect.map((found) => Option.fromNullishOr(found[0]))),
    // What the device tools read of a project (`threadWorkspaceRoot`): its folder, which the
    // shell carries.
    getById: (projectId: ProjectId) =>
      shells([projectId]).pipe(Effect.map((found) => Option.fromNullishOr(found[0]))),
    listShells: (options?: { readonly projectIds?: ReadonlyArray<ProjectId> }) =>
      shells(options?.projectIds),
    // The setup script runner's lookup by folder: the first active project rooted there, its
    // shell carrying the scripts. Upstream's `WorkspacePaths` also checks the folder exists,
    // which the checkout the runner is given always does.
    getByWorkspaceRoot: (workspaceRoot: string) =>
      shells(undefined).pipe(
        Effect.map((found) => {
          const trimmed = workspaceRoot.trim();
          const expanded =
            trimmed === "~" || trimmed.startsWith("~/")
              ? NodePath.join(NodeOs.homedir(), trimmed.slice(1))
              : trimmed;
          const root = NodePath.resolve(expanded);
          return Option.fromNullishOr(found.find((project) => project.workspaceRoot === root));
        }),
      ),
  } as unknown as ProjectService.ProjectService["Service"]);
};

/** A read cache that keeps nothing, as upstream's does with its cache turned off. */
const readCacheLayer = Layer.succeed(PullRequestReadCache.PullRequestReadCache, {
  get: (_key, lookup) => lookup,
  invalidate: () => Effect.void,
});

/** A service `GitManager` or `PullRequestService` holds but never uses for these reads. */
const absent = (tag: any): Layer.Layer<any> =>
  Layer.succeed(
    tag,
    new Proxy({}, {
      get: (_target, property) => {
        if (property === "then") return undefined;
        throw new Error(`tern's bridge has no ${tag.key}.${String(property)}`);
      },
    }),
  );

/** Asking Rust, for the stores and the orchestrator the Git actions read and write through. */
export class RustAsk extends Context.Service<RustAsk, { readonly ask: AskServer }>()(
  "tern/bridge/RustAsk",
) {}

const asked = <E>(ask: AskServer, method: string, params: unknown, fail: (cause: unknown) => E) =>
  Effect.tryPromise({ try: () => ask(method, params), catch: fail });

/**
 * `getThreadShell` as the Git actions read it, for the thread's project alone: `null` for a
 * thread that is missing or deleted.
 */
const threadShell = <E>(ask: AskServer, threadId: ThreadId, fail: (cause: unknown) => E) =>
  asked(ask, "threads.project", { threadId }, fail).pipe(
    Effect.map((answer) => {
      const projectId = (answer as { readonly projectId?: unknown } | null)?.projectId;
      return typeof projectId === "string" ? { id: threadId, projectId: ProjectId.make(projectId) } : null;
    }),
  );

/** A service with only `methods`; any other is a defect that names it. */
const partial = (tag: any, methods: Record<string, unknown>): Layer.Layer<any> =>
  Layer.succeed(
    tag,
    new Proxy(methods, {
      get: (target, property) => {
        if (typeof property === "string" && property in target) return target[property];
        if (property === "then") return undefined;
        throw new Error(`tern's bridge has no ${tag.key}.${String(property)}`);
      },
    }),
  );

const decodeProjection = Schema.decodeUnknownEffect(
  Schema.toCodecJson(OrchestrationV2ThreadProjection),
);
const decodeRuns = Schema.decodeUnknownEffect(Schema.toCodecJson(Schema.Array(OrchestrationV2Run)));

/**
 * The thread reads `GitManager` makes, asked of Rust: a thread's project, its projection for a
 * pull request's thread context, and a fork ancestor's runs, whose models it credits.
 */
const threadStoreLayer = (ask: AskServer) => {
  const readError = (threadId: ThreadId) => (cause: unknown) =>
    new ProjectionStore.ProjectionStoreReadError({ threadId, cause });
  return partial(ProjectionStore.ProjectionStoreV2, {
    getThreadShell: (threadId: ThreadId) => threadShell(ask, threadId, readError(threadId)),
    getThreadProjection: (threadId: ThreadId) =>
      asked(ask, "threads.projection", { threadId }, readError(threadId)).pipe(
        Effect.flatMap((projection) =>
          decodeProjection(projection).pipe(Effect.mapError(readError(threadId))),
        ),
      ),
    getThreadRecords: (threadId: ThreadId) =>
      asked(ask, "threads.runs", { threadId }, readError(threadId)).pipe(
        Effect.flatMap((runs) =>
          decodeRuns(runs).pipe(
            Effect.map((decoded) => ({ runs: decoded })),
            Effect.mapError(readError(threadId)),
          ),
        ),
      ),
  });
};

/** The project reads `GitManager` and the push refresh make, asked of Rust. */
const projectStoreLayer = (ask: AskServer) => {
  const storeError = (operation: string) => (cause: unknown) =>
    new ProjectStore.ProjectStoreV2Error({ operation, cause });
  return partial(ProjectStore.ProjectStoreV2, {
    findActiveByWorkspaceRoot: (workspaceRoot: string) =>
      asked(ask, "projects.byWorkspaceRoot", { workspaceRoot }, storeError("findActiveByWorkspaceRoot")).pipe(
        Effect.map(Option.fromNullishOr),
      ),
    getShell: (projectId: ProjectId) =>
      projectShells(ask, [projectId]).pipe(
        Effect.map((found) => Option.fromNullishOr(found[0])),
        Effect.mapError(storeError("getShell")),
      ),
    listShells: (options?: { readonly projectIds?: ReadonlyArray<ProjectId> }) =>
      projectShells(ask, options?.projectIds).pipe(Effect.mapError(storeError("listShells"))),
  });
};

/**
 * What the Git actions need of upstream's orchestrator: a thread's shell, and the commands they
 * dispatch (the link of a pull request they opened), which Rust decides and commits.
 */
const orchestratorOf = (ask: AskServer) =>
  ({
    getThreadShell: (threadId: ThreadId) => threadShell(ask, threadId, (cause) => cause),
    dispatch: (command: unknown) => asked(ask, "threads.dispatch", { command }, (cause) => cause),
  }) as unknown as Orchestrator.OrchestratorV2["Service"];

/** `serverCommandId` in `ws.ts`. */
const serverCommandId = (tag: string) =>
  Effect.sync(() => CommandId.make(`server:${tag}:${crypto.randomUUID()}`));

/** Reads a service from the bridge's main runtime, where the provider instances live. */
export type HostService = <S>(tag: any) => Promise<S>;

/** A service of the main runtime, shared rather than built again. */
const fromHost = (host: HostService, tag: any): Layer.Layer<any> =>
  Layer.effect(tag, Effect.promise(() => host(tag)));

export const makeSourceControlLayer = (
  input: HostInput,
  feed: SettingsFeed,
  ask: AskServer,
  host: HostService,
) => {
  const hostEnvironment = input.environment ?? process.env;
  const vcs = Layer.mergeAll(GitVcsDriver.layer, VcsDriverRegistry.layer).pipe(
    Layer.provideMerge(VcsProjectConfig.layer),
    Layer.provideMerge(VcsProcess.layer),
  );
  const registry = SourceControlProviderRegistry.layer.pipe(
    Layer.provideMerge(driversLayer),
    Layer.provideMerge(vcs),
  );
  const pullRequestProviders = Layer.effect(
    PullRequestProviderRegistry.PullRequestProviderRegistry,
    PullRequestProviderRegistry.make,
  );
  const pullRequests = PullRequestService.layer.pipe(
    Layer.provideMerge(pullRequestProviders),
    Layer.provideMerge(identityResolverLayer),
    Layer.provideMerge(
      Layer.mergeAll(
        projectsLayer(ask),
        readCacheLayer,
        absent(PullRequestFilesViewed.PullRequestFilesViewedRepository),
      ),
    ),
  );
  // Setup scripts run in Rust (`workspace.runScript`).
  const setupScripts = Layer.succeed(ProjectSetupScriptRunner.ProjectSetupScriptRunner, {
    runForThread: (scriptInput) =>
      Effect.tryPromise(() =>
        ask("workspace.runScript", {
          threadId: scriptInput.threadId,
          projectId: scriptInput.projectId,
          projectCwd: scriptInput.projectCwd,
          worktreePath: scriptInput.worktreePath,
          trigger: scriptInput.trigger ?? "setup",
          observeCompletion: false,
        }),
      ).pipe(
        Effect.map((result) => result as ProjectSetupScriptRunner.ProjectSetupScriptRunnerResult),
        Effect.mapError((cause) => cause as never),
      ),
  });
  const gitManager = GitManager.layer.pipe(
    Layer.provideMerge(pullRequests),
    Layer.provideMerge(
      Layer.mergeAll(
        fromHost(host, ProviderRegistry.ProviderRegistry),
        setupScripts,
        threadStoreLayer(ask),
        projectStoreLayer(ask),
      ),
    ),
  );
  // `TextGeneration` runs on the main runtime's provider instances and installation gate, with
  // Claude's and Codex's requests run in Rust (`textGeneration.ts`).
  const textGeneration = makeTextGenerationLayer(ask).pipe(
    Layer.provide(
      Layer.mergeAll(
        fromHost(host, ProviderInstanceRegistry.ProviderInstanceRegistry),
        fromHost(host, ProviderInstallationGate.ProviderInstallationGate),
        SecretResolver.layer,
      ),
    ),
  );
  return GitWorkflowService.layer.pipe(
    Layer.provideMerge(gitManager),
    Layer.provideMerge(textGeneration),
    Layer.provideMerge(registry),
    Layer.provideMerge(settingsLayer(feed)),
    Layer.provideMerge(
      Layer.mergeAll(
        Layer.succeed(RustAsk, { ask }),
        FeatureFlags.layer,
        Layer.succeed(HostProcess.Environment, hostEnvironment),
      ),
    ),
    Layer.provideMerge(Layer.succeed(HostProcess.Environment, hostEnvironment)),
    Layer.provideMerge(ServerConfig.layerTest(input.paths.cwd, input.paths.baseDir)),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer, FetchHttpClient.layer)),
  );
};

const rpc = (tag: string) => {
  const found = WsRpcGroup.requests.get(tag);
  if (found === undefined) throw new Error(`no RPC ${tag}`);
  return found as unknown as {
    readonly payloadSchema: Schema.Top;
    readonly successSchema: Schema.Top;
    readonly errorSchema: Schema.Top;
  };
};

/** An RPC's exit as Rust reads it: `{exit: "success", value}` or `{exit: "failure", error}`. */
type Answer = { readonly exit: string; readonly value?: unknown; readonly error?: unknown };

/** An RPC answered as upstream's handler answers it: its exit, encoded with the RPC's schemas. */
export const answerRpc = <A, E, R>(
  tag: string,
  payload: unknown,
  handle: (input: any) => Effect.Effect<A, E, R>,
) => {
  const { payloadSchema, successSchema, errorSchema } = rpc(tag);
  return Schema.decodeUnknownEffect(Schema.toCodecJson(payloadSchema))(payload).pipe(
    Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `${tag}: ${String(error)}`)),
    Effect.flatMap((input) => Effect.exit(handle(input))),
    Effect.flatMap((exit): Effect.Effect<Answer, E | Schema.SchemaError, unknown> =>
      Exit.isSuccess(exit)
        ? Schema.encodeUnknownEffect(Schema.toCodecJson(successSchema))(exit.value).pipe(
            Effect.map((value) => ({ exit: "success", value })),
          )
        : Exit.findErrorOption(exit).pipe(
            Option.match({
              onNone: () => Effect.failCause(exit.cause),
              onSome: (error) =>
                Schema.encodeUnknownEffect(Schema.toCodecJson(errorSchema))(error).pipe(
                  Effect.map((encoded) => ({ exit: "failure", error: encoded })),
                ),
            }),
          ),
    ),
  );
};

const decodeIdentity = Schema.decodeUnknownEffect(Schema.toCodecJson(RepositoryIdentity));
const encodeIdentity = Schema.encodeUnknownEffect(Schema.toCodecJson(RepositoryIdentity));
const encodeRemote = Schema.encodeUnknownEffect(
  Schema.toCodecJson(Schema.NullOr(VcsStatusRemoteResult)),
);

const invalid = (method: string) => (error: unknown) =>
  new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`);

/** The source control requests Rust sends, by method. */
export const sourceControlMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  // `vcs.refreshStatus`'s remote part, from the details Rust read without fetching again.
  "sourceControl.remoteStatus": (fields) =>
    Effect.gen(function* () {
      const workflow = yield* GitWorkflowService.GitWorkflowService;
      const remote = yield* Effect.exit(
        workflow.remoteStatus(
          { cwd: String(fields.cwd) },
          {
            refreshUpstream: false,
            statusDetails: fields.details as GitVcsDriver.GitRemoteStatusDetails,
          },
        ),
      );
      if (Exit.isSuccess(remote)) return { exit: "success", value: yield* encodeRemote(remote.value) };
      const error = Exit.findErrorOption(remote);
      if (Option.isNone(error)) return yield* Effect.failCause(remote.cause);
      const { errorSchema } = rpc("vcs.refreshStatus");
      return {
        exit: "failure",
        error: yield* Schema.encodeUnknownEffect(Schema.toCodecJson(errorSchema))(error.value),
      };
    }),
  // The provider of a remote no definition claims, as `GitManager.resolveHostingProvider` reads it.
  "sourceControl.resolveContext": (fields) =>
    Effect.gen(function* () {
      const registry = yield* SourceControlProviderRegistry.SourceControlProviderRegistry;
      const handle = yield* registry
        .resolveHandle({ cwd: String(fields.cwd), context: fields.context as never })
        .pipe(Effect.orElseSucceed(() => null));
      return handle?.context ?? null;
    }),
  "repositoryIdentity.refine": (fields) =>
    decodeIdentity(fields.identity).pipe(
      Effect.mapError(invalid("repositoryIdentity.refine")),
      Effect.flatMap((identity) =>
        refineIdentity(identity).pipe(Effect.orElseSucceed(() => identity)),
      ),
      Effect.flatMap(encodeIdentity),
    ),
  "pullRequests.checks": (fields) =>
    Effect.gen(function* () {
      const pullRequests = yield* PullRequestService.PullRequestService;
      return yield* answerRpc("pullRequests.checks", fields.payload, (input) =>
        pullRequests.withRoutingCredential(input, pullRequests.checks(input)),
      );
    }),
  "git.resolvePullRequest": (fields) =>
    Effect.gen(function* () {
      const workflow = yield* GitWorkflowService.GitWorkflowService;
      return yield* answerRpc("git.resolvePullRequest", fields.payload, (input) =>
        workflow.resolvePullRequest(input),
      );
    }),
  // Rust checks a local checkout is idle first (`assertCheckoutIdle`), and has no status to refresh.
  "git.preparePullRequestThread": (fields) =>
    Effect.gen(function* () {
      const workflow = yield* GitWorkflowService.GitWorkflowService;
      return yield* answerRpc("git.preparePullRequestThread", fields.payload, (input) =>
        workflow.preparePullRequestThread(input),
      );
    }),
  "pullRequests.read": (fields) => readPullRequest(fields),
  "threadPullRequests.link": (fields) =>
    linkPullRequest(fields).pipe(Effect.mapError(invalid("threadPullRequests.link"))),
  "threadPullRequests.unlink": (fields) =>
    unlinkPullRequest(fields).pipe(Effect.mapError(invalid("threadPullRequests.unlink"))),
};

const encodeRead = {
  summary: Schema.encodeUnknownEffect(Schema.toCodecJson(PullRequestSummary)),
  detail: Schema.encodeUnknownEffect(Schema.toCodecJson(PullRequestDetail)),
  activity: Schema.encodeUnknownEffect(Schema.toCodecJson(PullRequestActivity)),
  threadComments: Schema.encodeUnknownEffect(Schema.toCodecJson(PullRequestThreadCommentsResult)),
  stack: Schema.encodeUnknownEffect(Schema.toCodecJson(Schema.NullOr(PullRequestStack))),
};

/** The reason and lift time of a rate limit anywhere in `error`'s causes (`rateLimitRetryAt`). */
const rateLimitRetryAt = (error: unknown): number | undefined => {
  let current: unknown = error;
  while (current instanceof Error) {
    const provider = current as { _tag?: unknown; reason?: unknown; retryAt?: unknown };
    if (provider._tag === "PullRequestProviderError" && provider.reason === "rate-limited") {
      return typeof provider.retryAt === "number" ? provider.retryAt : undefined;
    }
    current = (current as { cause?: unknown }).cause;
  }
  return undefined;
};

/**
 * One of `PullRequestService`'s reads, which the pull request reactors in Rust make
 * (`threads::pull_request_sync`, `threads::pull_request_watch`): its value encoded with the
 * contract's schema, or the failure's tag, reasons and message, which is all they act on.
 */
const readPullRequest = Effect.fn("tern.readPullRequest")(function* (fields: Record<string, unknown>) {
  const pullRequests = yield* PullRequestService.PullRequestService;
  const input = fields.input as never;
  const options = (fields.options ?? undefined) as never;
  const method = String(fields.method);
  const read: Effect.Effect<unknown, unknown> = (() => {
    switch (method) {
      case "summary":
        return pullRequests.summary(input, options).pipe(Effect.flatMap(encodeRead.summary));
      case "detail":
        return pullRequests.detail(input).pipe(Effect.flatMap(encodeRead.detail));
      case "activity":
        return pullRequests.activity(input).pipe(Effect.flatMap(encodeRead.activity));
      case "threadComments":
        return pullRequests.threadComments(input).pipe(Effect.flatMap(encodeRead.threadComments));
      case "stack":
        return pullRequests.stack(input, options).pipe(Effect.flatMap(encodeRead.stack));
      case "watchFingerprint":
        return pullRequests.watchFingerprint(input);
      case "batchesReads":
        return pullRequests.batchesReads(input);
      default:
        return Effect.fail(new RpcError(ErrorCode.invalidParams, `pullRequests.read: no read ${method}`));
    }
  })();
  const exit = yield* Effect.exit(read);
  if (Exit.isSuccess(exit)) return { exit: "success", value: exit.value ?? null };
  const error = Exit.findErrorOption(exit);
  if (Option.isNone(error)) return yield* Effect.failCause(exit.cause as Cause.Cause<never>);
  const failure = error.value as {
    _tag?: string;
    reason?: string;
    message?: string;
    cause?: { _tag?: string; reason?: string };
  };
  if (failure instanceof RpcError) return yield* Effect.fail(failure);
  return {
    exit: "failure",
    error: {
      _tag: failure._tag ?? "",
      ...(failure.reason === undefined ? {} : { reason: failure.reason }),
      ...(failure._tag === "PullRequestOperationError" &&
      failure.cause?._tag === "PullRequestProviderError"
        ? { providerReason: failure.cause.reason }
        : {}),
      ...(rateLimitRetryAt(failure) === undefined ? {} : { retryAt: rateLimitRetryAt(failure) }),
      message: String(failure.message ?? failure),
    },
  };
});

const decodeLinks = Schema.decodeUnknownEffect(Schema.toCodecJson(Schema.Array(ThreadPullRequestLink)));
const encodeLinks = Schema.encodeUnknownEffect(Schema.toCodecJson(Schema.Array(ThreadPullRequestLink)));
const decodeLinked = Schema.decodeUnknownEffect(
  Schema.toCodecJson(Schema.NullOr(ThreadLinkedPullRequest)),
);
const encodeLinked = Schema.encodeUnknownEffect(
  Schema.toCodecJson(Schema.NullOr(ThreadLinkedPullRequest)),
);

interface LinkCommand {
  readonly host: string;
  readonly repository: string;
  readonly number: number;
  readonly url: string;
  readonly source: ThreadPullRequestLink["source"];
  readonly repositoryWebUrl?: string;
}

/**
 * The `thread.pull-request.link` case of `Orchestrator.ts`'s thread decider, on the thread's
 * pull request fields Rust read: the links it leaves, or `changed: false` when the thread keeps
 * its links. A link's identity reads its URL through the source control definitions, which live
 * here, so Rust asks for it inside the command's transaction and commits the answer.
 */
const linkPullRequest = Effect.fn("tern.linkPullRequest")(function* (fields: Record<string, unknown>) {
  const stored = (fields.thread ?? {}) as Record<string, unknown>;
  const thread = {
    ...(stored.pullRequests === undefined
      ? {}
      : { pullRequests: yield* decodeLinks(stored.pullRequests) }),
    ...(stored.linkedPullRequest === undefined
      ? {}
      : { linkedPullRequest: yield* decodeLinked(stored.linkedPullRequest) }),
    ...(stored.branchPullRequest === undefined
      ? {}
      : { branchPullRequest: yield* decodeLinked(stored.branchPullRequest) }),
  };
  const command = fields.command as LinkCommand;
  const now = DateTime.makeUnsafe(String(fields.now));
  const key = normalizeThreadPullRequestKey(command);
  const links = threadPullRequestsOf(thread);
  const existing = links.find((link) => threadPullRequestKeysEqual(link, key));
  const undismisses =
    existing?.source === "stack-dismissed" &&
    command.source !== "stack" &&
    command.source !== "stack-dismissed";
  if (existing && !undismisses) return { changed: false };
  const link = existing
    ? {
        ...existing,
        source: command.source,
        url: canonicalizeGitCafePullRequestUrl(command.url),
        ...(command.repositoryWebUrl !== undefined && {
          repositoryWebUrl: command.repositoryWebUrl,
        }),
      }
    : {
        ...key,
        url: canonicalizeGitCafePullRequestUrl(command.url),
        ...(command.repositoryWebUrl !== undefined && {
          repositoryWebUrl: command.repositoryWebUrl,
        }),
        source: command.source,
        linkedAt: DateTime.formatIso(now),
        snapshot: null,
        stack: null,
      };
  const branch = thread.branchPullRequest;
  const branchKey = branch ? legacyThreadPullRequestKey(branch) : null;
  // A link hides the branch pull request, so the first one keeps it: always when the user
  // links, and for one opened here when it is in another repository, such as a tracked one.
  const keepsBranchPullRequest =
    command.source === "manual" ||
    (command.source === "created" &&
      branchKey !== null &&
      (branchKey.host !== key.host || branchKey.repository !== key.repository));
  const pullRequests = [
    ...(keepsBranchPullRequest &&
    branch &&
    branchKey &&
    visibleThreadPullRequests(links).length === 0 &&
    !threadPullRequestKeysEqual(branchKey, key) &&
    !links.some((entry) => threadPullRequestKeysEqual(entry, branchKey))
      ? [
          {
            ...branchKey,
            url: canonicalizeGitCafePullRequestUrl(branch.url),
            source: "manual" as const,
            linkedAt: DateTime.formatIso(now),
            snapshot: null,
            stack: null,
          },
        ]
      : []),
    ...links.filter((entry) => !threadPullRequestKeysEqual(entry, key)),
    link,
  ];
  const linkedPullRequest =
    thread.linkedPullRequest &&
    pullRequests.some(
      (entry) =>
        entry.source !== "stack-dismissed" &&
        threadPullRequestKeysEqual(entry, legacyThreadPullRequestKey(thread.linkedPullRequest!)),
    )
      ? thread.linkedPullRequest
      : null;
  return {
    changed: true,
    pullRequests: yield* encodeLinks(pullRequests),
    linkedPullRequest: yield* encodeLinked(linkedPullRequest),
  };
});

/** `withPullRequestWatch` in `Orchestrator.ts`, with no watch: an ended one is kept as such. */
const withoutPullRequestWatch = (link: ThreadPullRequestLink): ThreadPullRequestLink => {
  const { watch: previous, endedWatch, ...rest } = link;
  const ended = previous ?? endedWatch;
  return ended === undefined ? rest : { ...rest, endedWatch: ended };
};

/**
 * The `thread.pull-request.unlink` case of `Orchestrator.ts`'s thread decider, as
 * `linkPullRequest` is: a link in a stack stays, dismissed, and any other is removed.
 */
const unlinkPullRequest = Effect.fn("tern.unlinkPullRequest")(function* (
  fields: Record<string, unknown>,
) {
  const stored = (fields.thread ?? {}) as Record<string, unknown>;
  const thread = {
    ...(stored.pullRequests === undefined
      ? {}
      : { pullRequests: yield* decodeLinks(stored.pullRequests) }),
    ...(stored.linkedPullRequest === undefined
      ? {}
      : { linkedPullRequest: yield* decodeLinked(stored.linkedPullRequest) }),
    ...(stored.branchPullRequest === undefined
      ? {}
      : { branchPullRequest: yield* decodeLinked(stored.branchPullRequest) }),
  };
  const key = normalizeThreadPullRequestKey(fields.command as LinkCommand);
  const links = threadPullRequestsOf(thread);
  const existing = links.find((link) => threadPullRequestKeysEqual(link, key));
  if (!existing) return { changed: false };
  const belongsToStack =
    existing.source === "stack" ||
    existing.stack !== null ||
    links.some(
      (link) =>
        link.host.toLowerCase() === key.host &&
        link.repository.toLowerCase() === key.repository &&
        link.stack?.layers.some((layer) => layer.number === key.number),
    );
  const pullRequests = belongsToStack
    ? links.map((link) =>
        link === existing
          ? { ...withoutPullRequestWatch(link), source: "stack-dismissed" as const }
          : link,
      )
    : links.filter((link) => link !== existing);
  const linkedPullRequest =
    thread.linkedPullRequest &&
    pullRequests.some(
      (entry) =>
        entry.source !== "stack-dismissed" &&
        threadPullRequestKeysEqual(entry, legacyThreadPullRequestKey(thread.linkedPullRequest!)),
    )
      ? thread.linkedPullRequest
      : null;
  return {
    changed: true,
    pullRequests: yield* encodeLinks(pullRequests),
    linkedPullRequest: yield* encodeLinked(linkedPullRequest),
  };
});

/** The Git actions' streams, which run here rather than in the main runtime. */
export const sourceControlStreams: Record<
  string,
  (input: any, caller: unknown) => Stream.Stream<unknown, unknown, any>
> = {
  // `ws.ts`'s handler: the action's progress, the link of a pull request it opened to the thread,
  // the pull request refresh after a push, then the end. Own mode keeps no status to refresh.
  "git.runStackedAction": (input) =>
    Stream.unwrap(
      Effect.gen(function* () {
        const workflow = yield* GitWorkflowService.GitWorkflowService;
        const { ask } = yield* RustAsk;
        const projects = yield* ProjectService.ProjectService;
        const identities = yield* RepositoryIdentityResolver.RepositoryIdentityResolver;
        const projectStore = yield* ProjectStore.ProjectStoreV2;
        const pullRequests = yield* PullRequestService.PullRequestService;
        const engine = orchestratorOf(ask);
        return Stream.callback<unknown, unknown>((queue) =>
          workflow
            .runStackedAction(input, {
              actionId: input.actionId,
              progressReporter: {
                publish: (event) => Queue.offer(queue, event).pipe(Effect.asVoid),
              },
            })
            .pipe(
              Effect.matchCauseEffect({
                onFailure: (cause) => Queue.failCause(queue, cause),
                onSuccess: (result) =>
                  (input.threadId === undefined
                    ? Effect.void
                    : linkCreatedPullRequest({
                        threadId: input.threadId,
                        cwd: input.cwd,
                        result,
                        commandId: serverCommandId("pr-created-link"),
                      }).pipe(
                        Effect.provideService(Orchestrator.OrchestratorV2, engine),
                        Effect.provideService(ProjectService.ProjectService, projects),
                        Effect.provideService(
                          RepositoryIdentityResolver.RepositoryIdentityResolver,
                          identities,
                        ),
                      )
                  ).pipe(
                    Effect.andThen(
                      refreshPushedPullRequests(input, result).pipe(
                        Effect.provideService(Orchestrator.OrchestratorV2, engine),
                        Effect.provideService(ProjectStore.ProjectStoreV2, projectStore),
                        Effect.provideService(PullRequestService.PullRequestService, pullRequests),
                      ),
                    ),
                    Effect.andThen(Queue.end(queue).pipe(Effect.asVoid)),
                  ),
              }),
            ),
        );
      }),
    ),
};

/** The runtime for source control requests, built on the first one. */
export const makeSourceControlRuntime = (
  input: HostInput,
  feed: SettingsFeed,
  ask: AskServer,
  host: HostService,
) => {
  let runtime: ManagedRuntime.ManagedRuntime<any, any> | undefined;
  return {
    get: () => {
      runtime ??= ManagedRuntime.make(
        makeSourceControlLayer(input, feed, ask, host) as Layer.Layer<any, any, never>,
      );
      return runtime;
    },
    dispose: () => runtime?.dispose() ?? Promise.resolve(),
  };
};

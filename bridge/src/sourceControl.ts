// The remaining source control services for the bridge's agent tools and secret-backed credentials.

import * as NodeOs from "node:os";
import * as NodePath from "node:path";

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  isSecretReference,
  OrchestrationProjectShell,
  ProjectId,
  RepositoryIdentity,
  ThreadId,
} from "@t3tools/contracts";
import * as SecretResolverCore from "@t3tools/secret-provider-core/server/SecretResolver";
import * as FeatureFlags from "@t3tools/shared/FeatureFlags";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as SourceControlHost from "@t3tools/source-control-core/server/SourceControlHost";
import * as SourceControlRateLimit from "@t3tools/source-control-core/server/SourceControlRateLimit";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";
import { FetchHttpClient } from "effect/http";

import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as GitManager from "#upstream/apps/server/src/git/GitManager.ts";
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
import { requireSettingsSecret } from "#upstream/apps/server/src/secrets/settingsSecretValue.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as BuiltInDrivers from "#upstream/apps/server/src/sourceControl/builtInDrivers.ts";
import { BUILT_IN_SOURCE_CONTROL_DRIVER_LIST } from "#upstream/apps/server/src/sourceControl/sourceControlDefinitions.ts";
import { resolveSourceControlHostSecrets } from "#upstream/apps/server/src/sourceControl/sourceControlHostSecrets.ts";
import * as SourceControlProviderRegistry from "#upstream/apps/server/src/sourceControl/SourceControlProviderRegistry.ts";
import * as GitVcsDriver from "#upstream/apps/server/src/vcs/GitVcsDriver.ts";
import * as VcsDriverRegistry from "#upstream/apps/server/src/vcs/VcsDriverRegistry.ts";
import * as VcsProcess from "#upstream/apps/server/src/vcs/VcsProcess.ts";
import * as VcsProjectConfig from "#upstream/apps/server/src/vcs/VcsProjectConfig.ts";

import { type AskServer, type HostInput, type SettingsFeed, settingsLayer } from "./host.ts";
import { makeTextGenerationLayer } from "./textGeneration.ts";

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

const threadStoreLayer = (ask: AskServer) =>
  partial(ProjectionStore.ProjectionStoreV2, {
    getThreadShell: (threadId: ThreadId) =>
      threadShell(ask, threadId, (cause) =>
        new ProjectionStore.ProjectionStoreReadError({ threadId, cause }),
      ),
  });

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
  const gitManager = GitManager.layer.pipe(
    Layer.provideMerge(pullRequests),
    Layer.provideMerge(
      Layer.mergeAll(
        fromHost(host, ProviderRegistry.ProviderRegistry),
        absent(ProjectSetupScriptRunner.ProjectSetupScriptRunner),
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
  return gitManager.pipe(
    Layer.provideMerge(textGeneration),
    Layer.provideMerge(registry),
    Layer.provideMerge(settingsLayer(feed)),
    Layer.provideMerge(
      Layer.mergeAll(
        FeatureFlags.layer,
        Layer.succeed(HostProcess.Environment, hostEnvironment),
      ),
    ),
    Layer.provideMerge(Layer.succeed(HostProcess.Environment, hostEnvironment)),
    Layer.provideMerge(ServerConfig.layerTest(input.paths.cwd, input.paths.baseDir)),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer, FetchHttpClient.layer)),
  );
};

/** The source control requests Rust sends, by method. */
export const sourceControlMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  // A saved credential may reference a secret provider the bridge still hosts.
  // Resolve only the configured reference for the requested host.
  "settings.resolveGitHubToken": (fields) =>
    Effect.gen(function* () {
      const host = fields.host;
      if (typeof host !== "string" || !/^[a-z0-9.-]+(?::[0-9]{1,5})?$/.test(host)) return null;
      const settings = yield* ServerSettings.ServerSettingsService;
      const github = (yield* settings.getSettings).sourceControlHosts["github"];
      const tokens = github?.tokens;
      if (tokens === null || typeof tokens !== "object" || !Object.hasOwn(tokens, host)) return null;
      const reference = (tokens as Record<string, unknown>)[host];
      if (!isSecretReference(reference)) return null;
      const resolver = yield* SecretResolverCore.SecretResolver;
      return yield* requireSettingsSecret(resolver, reference).pipe(Effect.orElseSucceed(() => null));
    }),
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

// The services upstream's provider drivers run on, built from what Rust sends
// in `initialize` instead of from upstream's settings file, secrets and
// database. The layer graph follows `provider/ProviderInstanceRegistryHydration.ts`
// and `server.ts` in upstream's server.

import { createHash } from "node:crypto";

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  type EnvironmentId,
  type ServerSettings as ServerSettingsType,
  ServerSettings,
} from "@t3tools/contracts";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as ProviderEventLoggers from "@t3tools/provider-core/server/ProviderEventLoggers";
import * as ProviderHost from "@t3tools/provider-core/server/ProviderHost";
import * as ProviderLatestVersions from "@t3tools/provider-core/server/ProviderLatestVersions";
import { ProviderCredentialError } from "@t3tools/provider-core/server/errors";
import * as AcpRegistrySupport from "@t3tools/provider-acp-registry/server/AcpRegistrySupport";
import * as CursorAgentSdkProcessRunner from "@t3tools/provider-cursor/server/CursorAgentSdkProcessRunner";
import * as CursorSdk from "@t3tools/provider-cursor/server/CursorSdk";
import * as OpenCodeRuntime from "@t3tools/provider-opencode/server/OpenCodeRuntime";
import * as OpenCodeServerLedger from "@t3tools/provider-opencode/server/OpenCodeServerLedger";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as PubSub from "effect/PubSub";
import * as Ref from "effect/Ref";
import * as Schema from "effect/Schema";
import * as Stream from "effect/Stream";
import { FetchHttpClient } from "effect/http";

import * as ServerSecretStore from "#upstream/apps/server/src/auth/ServerSecretStore.ts";
import * as BackgroundPolicy from "#upstream/apps/server/src/background/BackgroundPolicy.ts";
import * as HostPowerMonitor from "#upstream/apps/server/src/background/HostPowerMonitor.ts";
import * as ServerEnvironment from "#upstream/apps/server/src/environment/ServerEnvironment.ts";
import * as ClaudeAdapterV2 from "#upstream/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts";
import * as CodexAdapterV2 from "#upstream/apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts";
import { resolveAttachmentPath } from "#upstream/apps/server/src/attachmentStore.ts";
import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as AgentScope from "#upstream/apps/server/src/process/agentScope.ts";
import * as AntigravityInstallation from "#upstream/apps/server/src/provider/AntigravityInstallation.ts";
import * as CodexInstallation from "#upstream/apps/server/src/provider/CodexInstallation.ts";
import * as CodexManagedTokenBroker from "#upstream/apps/server/src/provider/CodexManagedTokenBroker.ts";
import * as DocumentText from "#upstream/apps/server/src/provider/DocumentText.ts";
import * as ProviderInstallationGate from "#upstream/apps/server/src/provider/ProviderInstallationGate.ts";
import * as ModelManifest from "#upstream/apps/server/src/provider/ModelManifest.ts";
import { BUILT_IN_DRIVERS } from "#upstream/apps/server/src/provider/builtInDrivers.ts";
import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import * as ProviderInstanceRegistryMutator from "#upstream/apps/server/src/provider/ProviderInstanceRegistryMutator.ts";
import { deriveProviderInstanceConfigMap } from "#upstream/apps/server/src/provider/ProviderInstanceRegistryHydration.ts";
import * as ResetCreditCoordinator from "#upstream/apps/server/src/provider/resetCreditCoordinator.ts";
import * as SecretResolver from "#upstream/apps/server/src/secrets/SecretResolver.ts";
import * as SettingsService from "#upstream/apps/server/src/serverSettings.ts";

import * as PortScanner from "#upstream/apps/server/src/preview/PortScanner.ts";

import { AntigravityDriverWithLocalCli } from "./antigravityLocal.ts";
import { nativeCodexInstallationLayer } from "./codexInstallation.ts";

/** What `initialize` carries besides the protocol version and baseline. */
export interface HostInput {
  readonly paths: {
    readonly cwd: string;
    readonly baseDir: string;
  };
  /**
   * The effective settings, encoded as `server.getSettings` encodes them, with the secrets
   * Rust keeps in the secret store filled in, as upstream's settings service hands them to its
   * own services.
   */
  readonly settings: unknown;
  /**
   * Subagent threads made before short ids, which keep their stored id when
   * resumed (`layerIdAllocator` in upstream's
   * `provider/ProviderOrchestrationAdapterInfrastructure.ts`).
   */
  readonly legacySubagentThreadIds?: ReadonlyArray<string>;
  /** The environment providers start in; the bridge's own when absent. */
  readonly environment?: Record<string, string>;
  readonly nativeCodexInstallation?: boolean;
}

/** Asks Rust; see `Bridge to server requests` in the protocol. */
export type AskServer = (method: string, params: unknown, signal?: AbortSignal) => Promise<unknown>;

/** Asking Rust, for the handlers that need it. */
export class ServerAsk extends Context.Service<ServerAsk, { readonly ask: AskServer }>()(
  "tern/bridge/ServerAsk",
) {}

const decodeSettings = Schema.decodeUnknownEffect(Schema.toCodecJson(ServerSettings));

/** The settings Rust sent last, and their changes. */
export interface SettingsFeed {
  readonly set: (encoded: unknown) => Effect.Effect<void, Schema.SchemaError>;
  readonly current: Ref.Ref<ServerSettingsType>;
  readonly changes: PubSub.PubSub<ServerSettingsType>;
}

export const makeSettingsFeed = (encoded: unknown) =>
  Effect.gen(function* () {
    const current = yield* Ref.make(yield* decodeSettings(encoded));
    const changes = yield* PubSub.unbounded<ServerSettingsType>();
    const feed: SettingsFeed = {
      current,
      changes,
      set: (next) =>
        decodeSettings(next).pipe(
          Effect.tap((settings) => Ref.set(current, settings)),
          Effect.tap((settings) => PubSub.publish(changes, settings)),
          Effect.asVoid,
        ),
    };
    return feed;
  });

/** `ServerSettingsService` reading Rust's settings. Rust alone writes them. */
export const settingsLayer = (feed: SettingsFeed) =>
  Layer.succeed(SettingsService.ServerSettingsService, {
    start: Effect.void,
    ready: Effect.void,
    getSettings: Ref.get(feed.current),
    updateSettings: () => Effect.die("tern's bridge does not write settings"),
    updateProviderInstance: () => Effect.die("tern's bridge does not write settings"),
    updateProjectMcpServer: () => Effect.die("tern's bridge does not write settings"),
    withSettingsSnapshot: (use) => Ref.get(feed.current).pipe(Effect.flatMap(use)),
    streamChanges: Stream.fromPubSub(feed.changes),
    subscribeChanges: PubSub.subscribe(feed.changes).pipe(Effect.map(Stream.fromSubscription)),
  } as SettingsService.ServerSettingsService["Service"]);

// Secret bytes cross the pipe as unpadded base64url.
const base64 = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64url");
const fromBase64 = (value: string) => new Uint8Array(Buffer.from(value, "base64url"));

/** A call to Rust as an Effect, failing with what `fail` makes of the cause. */
const askEffect = <E>(ask: AskServer, method: string, params: unknown, fail: (cause: unknown) => E) =>
  Effect.tryPromise({ try: () => ask(method, params), catch: fail });

/**
 * Upstream's `ServerSecretStore`, kept by Rust in `userdata/secrets` (`secrets.*`), so the
 * services that read it here (Codex's managed token broker, the provider credentials) and Rust
 * share one store.
 */
const secretStoreLayer = (ask: AskServer) => {
  const failure = (name: string) => (cause: unknown) =>
    new ServerSecretStore.SecretStoreReadError({ resource: `secret ${name}`, cause });
  const persist = (name: string) => (cause: unknown) =>
    new ServerSecretStore.SecretStorePersistError({ resource: `secret ${name}`, cause });
  const value = (answer: unknown) => (answer as { readonly value?: string | null } | null)?.value;
  return Layer.succeed(ServerSecretStore.ServerSecretStore, {
    get: (name) =>
      askEffect(ask, "secrets.get", { name }, failure(name)).pipe(
        Effect.map((answer) => {
          const found = value(answer);
          return typeof found === "string" ? Option.some(fromBase64(found)) : Option.none();
        }),
      ),
    set: (name, bytes) =>
      askEffect(ask, "secrets.set", { name, value: base64(bytes) }, persist(name)).pipe(
        Effect.asVoid,
      ),
    create: (name, bytes) =>
      askEffect(ask, "secrets.create", { name, value: base64(bytes) }, persist(name)).pipe(
        Effect.asVoid,
      ),
    getOrCreateRandom: (name, bytes) =>
      askEffect(ask, "secrets.getOrCreateRandom", { name, bytes }, persist(name)).pipe(
        Effect.map((answer) => fromBase64(String(value(answer) ?? ""))),
      ),
    remove: (name) =>
      askEffect(
        ask,
        "secrets.remove",
        { name },
        (cause) => new ServerSecretStore.SecretStoreRemoveError({ resource: `secret ${name}`, cause }),
      ).pipe(Effect.asVoid),
  });
};

/** The environment id Rust keeps (`environment.id`), which Codex's token broker names itself by. */
const environmentIdentityLayer = (ask: AskServer) =>
  Layer.succeed(ServerEnvironment.ServerEnvironmentIdentity, {
    getEnvironmentId: Effect.promise(() => ask("environment.id", {})).pipe(
      Effect.map((answer) => (answer as { readonly id: string }).id as EnvironmentId),
    ),
  });

/** `ProviderCredentialStore.make`'s secret name for a binding, which Rust computes the same way. */
export const credentialKey = (namespace: string, bindingId: string) =>
  `provider-auth-${createHash("sha256").update(`${namespace.length}:${namespace}${bindingId}`).digest("hex")}`;

/** `ProviderHost` from Rust's data. Credentials are kept by Rust. */
const providerHostLayer = (input: HostInput, feed: SettingsFeed, ask: AskServer) =>
  Layer.effect(
    ProviderHost.ProviderHost,
    Effect.gen(function* () {
      const config = yield* ServerConfig.ServerConfig;
      const background = yield* BackgroundPolicy.BackgroundPolicy;
      const manifest = yield* ModelManifest.ModelManifest;
      const credentialCall = (
        operation: "get" | "set" | "remove",
        params: Record<string, unknown>,
      ) =>
        askEffect(
          ask,
          `credentials.${operation}`,
          params,
          (cause) => new ProviderCredentialError({ operation, cause }),
        );
      return ProviderHost.ProviderHost.of({
        compatibility: Effect.fn("ProviderHost.compatibility")(function* (driver, version) {
          return ModelManifest.providerCompatibility(yield* manifest.current, driver, version);
        }),
        paths: {
          cwd: input.paths.cwd,
          baseDir: config.baseDir,
          stateDir: config.stateDir,
          providerStatusCacheDir: config.providerStatusCacheDir,
          attachmentsDir: config.attachmentsDir,
        },
        settings: {
          get: Ref.get(feed.current),
          withSnapshot: (use) => Ref.get(feed.current).pipe(Effect.flatMap(use)),
          changes: Stream.fromPubSub(feed.changes),
          subscribe: PubSub.subscribe(feed.changes).pipe(Effect.map(Stream.fromSubscription)),
        },
        // The client activity leases Rust passes on (`server.reportClientActivity`).
        shouldRunBackgroundWork: background.shouldRunScopeWork,
        resolveAttachmentPath: (attachment) =>
          resolveAttachmentPath({ attachmentsDir: config.attachmentsDir, attachment }),
        // The text Rust extracted beside an attachment (`tern-server-assets`).
        resolveExtractedTextPath: (path) =>
          DocumentText.resolveExtractedTextPath(path).pipe(Effect.provide(NodeServices.layer)),
        credentials: (namespace, bindingId) =>
          Effect.succeed({
            binding: { owner: "t3" as const, key: credentialKey(namespace, bindingId) },
            get: credentialCall("get", { namespace, bindingId }).pipe(
              Effect.map((answer) => {
                const value = (answer as { readonly value?: string | null } | null)?.value;
                return typeof value === "string" ? Option.some(fromBase64(value)) : Option.none();
              }),
            ),
            set: (credentials: Uint8Array) =>
              credentialCall("set", { namespace, bindingId, value: base64(credentials) }).pipe(
                Effect.asVoid,
              ),
            remove: credentialCall("remove", { namespace, bindingId }).pipe(Effect.asVoid),
          }),
      });
    }),
  );

/** Upstream's built-in drivers, with Antigravity extended for local `agy` CLI mode. */
export const HOSTED_DRIVERS = BUILT_IN_DRIVERS.map((driver) =>
  driver.driverKind === AntigravityDriverWithLocalCli.driverKind
    ? AntigravityDriverWithLocalCli
    : driver,
);

/** Cursor's SDK runs in a worker process started from upstream's server entry. */
// From source, upstream's own entry runs the worker; the packed bridge's entry
// (`bin.ts`) dispatches it itself.
const cursorWorkerLayer = (upstreamDir: string | undefined) =>
  CursorAgentSdkProcessRunner.layer(
    Effect.sync(() => ({
      command: process.execPath,
      args: [
        upstreamDir === undefined ? process.argv[1]! : `${upstreamDir}/apps/server/src/bin.ts`,
        "__cursor-sdk-worker",
      ],
    })),
  );

/**
 * Everything the drivers need, with the instance registry on top. The
 * registry builds the instances settings name and rebuilds them as settings
 * change, as upstream's does.
 */
export const makeHostLayer = (input: HostInput, feed: SettingsFeed, ask: AskServer, initial: ServerSettingsType) => {
  const hostEnvironment = input.environment ?? process.env;
  const infrastructure = Layer.mergeAll(
    ClaudeAdapterV2.layerQueryRunner,
    CodexAdapterV2.layerAppServerClientFactory,
    cursorWorkerLayer(process.env.TERN_UPSTREAM_DIR),
    CursorSdk.layer,
    IdAllocator.layerWithLegacySubagentThreads(new Set(input.legacySubagentThreadIds ?? [])),
  );
  const registry = ProviderInstanceRegistry.layer({
    drivers: HOSTED_DRIVERS,
    configMap: deriveProviderInstanceConfigMap(initial),
  }).pipe(
    Layer.provide(infrastructure),
    Layer.provide(AcpRegistrySupport.layerFromHost),
  );
  const services = Layer.mergeAll(
    Layer.succeed(ProviderEventLoggers.ProviderEventLoggers, ProviderEventLoggers.NoOpProviderEventLoggers),
    ResetCreditCoordinator.layer,
    ProviderLatestVersions.layer,
    McpProviderSessions.layer,
    ProviderContinuationRequests.layer,
    // Port discovery now runs in Rust; satisfy driver dependencies in the bridge host without scanning.
    PortScanner.layerTest,
    ProviderInstallationGate.layer,
    AntigravityInstallation.AntigravityInstallation.layer,
    input.nativeCodexInstallation
      ? nativeCodexInstallationLayer(input.paths.baseDir, ask)
      : CodexInstallation.CodexInstallation.layer,
    CodexManagedTokenBroker.layer,
  );
  const openCode = OpenCodeRuntime.layer.pipe(
    Layer.provide(
      Layer.unwrap(
        Effect.gen(function* () {
          const config = yield* ServerConfig.ServerConfig;
          return OpenCodeServerLedger.layer({ stateDir: config.stateDir });
        }),
      ),
    ),
  );
  // Upstream's desktop app reports the Mac's power state; tern-server has no such feed, so
  // the policy reads it as unknown, as upstream's server does without the desktop app.
  const background = BackgroundPolicy.layer.pipe(
    Layer.provide(Layer.effect(HostPowerMonitor.HostPowerMonitor, HostPowerMonitor.make())),
  );
  return registry.pipe(
    Layer.provideMerge(providerHostLayer(input, feed, ask)),
    Layer.provideMerge(Layer.mergeAll(services, openCode, AgentScope.layer)),
    Layer.provideMerge(
      Layer.mergeAll(
        background,
        SecretResolver.layer,
        ModelManifest.layerModelCatalog.pipe(Layer.provideMerge(ModelManifest.layer)),
      ),
    ),
    Layer.provideMerge(
      Layer.mergeAll(
        settingsLayer(feed),
        secretStoreLayer(ask),
        environmentIdentityLayer(ask),
        Layer.succeed(HostProcess.Environment, hostEnvironment),
      ),
    ),
    // Upstream's test layer derives every path from the base folder and makes
    // its folders, as the server does at startup, with logging off.
    Layer.provideMerge(ServerConfig.layerTest(input.paths.cwd, input.paths.baseDir)),
    Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer, FetchHttpClient.layer)),
  );
};

/** Reconciles the registry with every settings change, as upstream's watcher does. */
export const watchSettings = (feed: SettingsFeed) =>
  Effect.scoped(Effect.gen(function* () {
    const mutator = yield* ProviderInstanceRegistryMutator.ProviderInstanceRegistryMutator;
    const changes = yield* PubSub.subscribe(feed.changes);
    yield* Stream.fromSubscription(changes).pipe(
      Stream.runForEach((settings) => mutator.reconcile(deriveProviderInstanceConfigMap(settings))),
    );
  }));

export { ProviderInstanceRegistry };

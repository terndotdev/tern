// Upstream's provider services on the host's instance registry, and the RPC
// handlers `ws.ts` runs for them: provider statuses and refreshes
// (`ProviderRegistry`, with the model manifest refreshed from the network),
// usage limit sources, sign-in (`ProviderAuthService`), installation, usage
// limit reset credits, and the client activity leases that gate background
// work (`BackgroundPolicy`). The layer graph follows `server.ts` in upstream's
// server.
//
// `ProviderAuthService` stops the sessions a changed sign-in invalidates; the
// sessions are Rust's, so the two services it reads them through ask Rust
// (`providerSessions.*`).

import {
  AuthSessionId,
  ProviderDriverKind,
  ProviderInstanceId,
  ProviderSessionId,
  ProviderSetupError,
  RpcClientId,
  ServerProvider,
  ThreadId,
  WsRpcGroup,
} from "@t3tools/contracts";
import * as SecretResolver from "@t3tools/secret-provider-core/server/SecretResolver";
import * as ModelCatalog from "@t3tools/provider-core/server/ModelCatalog";
import type { ProviderUsageLimitsReport } from "@t3tools/provider-core/server/snapshot";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as FileSystem from "effect/FileSystem";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";
import * as Stream from "effect/Stream";

import * as BackgroundPolicy from "#upstream/apps/server/src/background/BackgroundPolicy.ts";
import * as ProjectionStore from "#upstream/apps/server/src/orchestration-v2/ProjectionStore.ts";
import * as ProviderSessionManager from "#upstream/apps/server/src/orchestration-v2/ProviderSessionManager.ts";
import * as AntigravityInstallation from "#upstream/apps/server/src/provider/AntigravityInstallation.ts";
import * as CodexInstallation from "#upstream/apps/server/src/provider/CodexInstallation.ts";
import * as ProviderAuthService from "#upstream/apps/server/src/provider/ProviderAuthService.ts";
import * as ProviderInstallation from "#upstream/apps/server/src/provider/providerInstallation.ts";
import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import {
  resolveClaudeModelCatalog,
  scopeClaudeModelCatalog,
} from "#upstream/apps/server/src/provider/ClaudeModelCatalog.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as SettingsService from "#upstream/apps/server/src/serverSettings.ts";
import { invalidateSettingsSecrets } from "#upstream/apps/server/src/sourceControl/sourceControlHostSecrets.ts";
import { makeIsManagedWorktreePath } from "#upstream/apps/server/src/worktreesDirectory.ts";
import * as UsageLimitSources from "#upstream/apps/server/src/usage/UsageLimitSources.ts";

import { type AskServer, ServerAsk } from "./host.ts";
import { ErrorCode, RpcError } from "./protocol.ts";

const asks = (ask: AskServer, method: string, params: unknown) =>
  Effect.tryPromise({ try: () => ask(method, params), catch: (cause) => cause });

/**
 * The two services `ProviderAuthService` reads sessions through, as far as it uses them: the
 * threads with sessions and each thread's sessions (`getRecoveryThreadIds("runtime")` and
 * `getThreadRecords(…, ["providerSessions"])`), and releasing one.
 */
const sessionsLayer = (ask: AskServer) =>
  Layer.mergeAll(
    Layer.succeed(ProjectionStore.ProjectionStoreV2, {
      getRecoveryThreadIds: (kind: string) =>
        kind === "runtime"
          ? asks(ask, "providerSessions.threads", {}).pipe(
              Effect.map((answer) => (answer as ReadonlyArray<string>).map((id) => ThreadId.make(id))),
            )
          : Effect.die(`tern's bridge reads no ${kind} recovery threads`),
      getThreadRecords: (threadId: string) =>
        asks(ask, "providerSessions.ofThread", { threadId }).pipe(
          Effect.map((sessions) => ({
            providerSessions: (sessions as ReadonlyArray<Record<string, unknown>>).map((session) => ({
              ...session,
              id: ProviderSessionId.make(String(session.id)),
              providerInstanceId: ProviderInstanceId.make(String(session.providerInstanceId)),
            })),
          })),
        ),
    } as unknown as ProjectionStore.ProjectionStoreV2["Service"]),
    Layer.succeed(ProviderSessionManager.ProviderSessionManagerV2, {
      release: (input: unknown) => asks(ask, "providerSessions.release", input).pipe(Effect.asVoid),
    } as unknown as ProviderSessionManager.ProviderSessionManagerV2["Service"]),
  );

/** Refreshes a driver's instances once its CLI's installed version changes (`server.ts`). */
const installationRefreshLayer = Layer.effectDiscard(
  Effect.gen(function* () {
    const antigravity = yield* AntigravityInstallation.AntigravityInstallation;
    const codex = yield* CodexInstallation.CodexInstallation;
    const instances = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
    const providers = yield* ProviderRegistry.ProviderRegistry;
    yield* Stream.merge(
      antigravity.changes.pipe(
        Stream.changesWith((a, b) => a.installedVersion === b.installedVersion),
        Stream.drop(1),
      ),
      codex.changes.pipe(
        Stream.changesWith((a, b) => a.installedVersion === b.installedVersion),
        Stream.drop(1),
      ),
    ).pipe(
      Stream.runForEach((state) =>
        instances.listInstances.pipe(
          Effect.flatMap((entries) =>
            Effect.forEach(
              entries.filter((instance) => instance.driverKind === state.driver),
              (instance) => providers.refreshInstance(instance.instanceId),
              { discard: true },
            ),
          ),
        ),
      ),
      Effect.forkScoped,
    );
  }),
);

/** The provider services, on top of the host layer. */
export const makeProvidersLayer = (ask: AskServer) =>
  Layer.mergeAll(
    ProviderAuthService.layer.pipe(Layer.provide(sessionsLayer(ask))),
    Layer.succeed(ServerAsk, { ask }),
    ProviderInstallation.layer,
    installationRefreshLayer,
  ).pipe(
    Layer.provideMerge(UsageLimitSources.layer),
    Layer.provideMerge(ProviderRegistry.layer),
  );

const encodeProviders = Schema.encodeUnknownEffect(Schema.toCodecJson(Schema.Array(ServerProvider)));

/** Every provider as the registry has them, encoded as the config stream sends them. */
export const currentProviders = Effect.gen(function* () {
  const registry = yield* ProviderRegistry.ProviderRegistry;
  return yield* encodeProviders(yield* registry.getProviders);
});

/** Sends each change of the providers to `send`, encoded, until interrupted. */
export const followProviders = (send: (providers: unknown) => void) =>
  Effect.gen(function* () {
    const registry = yield* ProviderRegistry.ProviderRegistry;
    yield* registry.streamChanges.pipe(
      Stream.runForEach((providers) =>
        encodeProviders(providers).pipe(
          Effect.map(send),
          Effect.catch(() => Effect.void),
        ),
      ),
    );
  });

/** Who sent a call: the auth session and the socket. */
export interface Caller {
  readonly authSessionId: AuthSessionId;
  readonly rpcClientId: RpcClientId;
}

const decodeCaller = (fields: Record<string, unknown>): Caller => ({
  authSessionId: AuthSessionId.make(String(fields.authSessionId ?? "")),
  rpcClientId: RpcClientId.make(Number(fields.rpcClientId ?? 0)),
});

/**
 * `ProjectService.workspaceScanDirectory`: a folder that is gone and was one of the server's
 * worktrees reads its project's folder instead, found through a thread that recorded it on a
 * branch (`threads.worktreeProjectRoot`, asked of Rust).
 */
const workspaceScanDirectory = Effect.fnUntraced(function* (cwd: string) {
  const fileSystem = yield* FileSystem.FileSystem;
  if (yield* fileSystem.exists(cwd).pipe(Effect.orElseSucceed(() => true))) return cwd;
  const isManaged = yield* makeIsManagedWorktreePath;
  if (!(yield* isManaged(cwd))) return cwd;
  const ask = yield* ServerAsk;
  const answer = yield* asks(ask.ask, "threads.worktreeProjectRoot", { worktreePath: cwd }).pipe(
    Effect.orElseSucceed(() => null),
  );
  const root = (answer as { readonly workspaceRoot?: unknown } | null)?.workspaceRoot;
  return typeof root === "string" ? root : cwd;
});

/** `server.refreshProviders` as `ws.ts` answers it, for the inputs tern-server serves. */
const refreshProviders = Effect.fnUntraced(function* (input: any) {
  const providerRegistry = yield* ProviderRegistry.ProviderRegistry;
  const usageLimitSources = yield* UsageLimitSources.UsageLimitSources;
  const providerInstances = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
  const secretResolver = yield* SecretResolver.SecretResolver;
  const serverSettings = yield* SettingsService.ServerSettingsService;
  if (input.modelCatalogOnly === true) {
    yield* providerRegistry.refreshModelCatalog;
    return { providers: [] };
  }
  if (input.limitsOnly === true) {
    yield* Effect.all(
      [
        input.instanceId === undefined ? usageLimitSources.refresh : Effect.void,
        providerRegistry.refreshUsageLimits(input.instanceId),
      ],
      { concurrency: "unbounded", discard: true },
    );
    return { providers: [] };
  }
  if (input.workspaceSnapshotsOnDemand === true) {
    // The on-demand workspace snapshots shape the answer for upstream's web client.
    return yield* new ProviderSetupError({
      instanceId: input.instanceId ?? ProviderInstanceId.make("unknown"),
      operation: "refresh",
      detail: "tern-server does not answer with on-demand workspace snapshots.",
    });
  }
  if (input.refreshModels) {
    yield* providerRegistry.invalidateModelCaches({
      instanceId: input.instanceId,
      cwd: input.cwd,
      fresh: input.fresh,
    });
  }
  if (input.reloadSecrets === true && input.instanceId === undefined) {
    yield* invalidateSettingsSecrets(secretResolver, serverSettings.getSettings);
  }
  if (input.instanceId === undefined) {
    yield* usageLimitSources.refresh;
  }
  let providers =
    input.cwd !== undefined && input.instanceId !== undefined
      ? yield* providerRegistry.refreshWorkspaceSnapshot({
          instanceId: input.instanceId,
          cwd: input.cwd,
          scanCwd: yield* workspaceScanDirectory(input.cwd),
          fresh: input.fresh === true,
        })
      : input.reloadSecrets === true
      ? yield* providerRegistry.reloadSecretsAndRefresh(input.instanceId)
      : input.instanceId !== undefined
        ? yield* providerRegistry.refreshInstance(input.instanceId)
        : yield* providerRegistry.refresh();
  if (input.refreshModels) {
    const instances = yield* providerInstances.listInstances;
    for (const instance of instances) {
      if (
        !instance.refreshModels ||
        (input.instanceId !== undefined && input.instanceId !== instance.instanceId) ||
        !providers.some(
          (provider) =>
            provider.instanceId === instance.instanceId && provider.enabled && provider.installed,
        )
      )
        continue;
      yield* instance.refreshModels().pipe(
        Effect.mapError(
          (error) =>
            new ProviderSetupError({
              instanceId: instance.instanceId,
              operation: "refresh-models",
              detail: error.detail,
            }),
        ),
      );
      providers = yield* providerRegistry.refreshInstance(instance.instanceId);
    }
  }
  if (input.omitProviders === true && (input.instanceId === undefined || input.cwd === undefined)) {
    return { providers: [] };
  }
  return { providers };
});

/** `provider.consumeResetCredit` as `ws.ts` answers it. */
const consumeResetCredit = Effect.fnUntraced(function* (input: any) {
  const usageLimitSources = yield* UsageLimitSources.UsageLimitSources;
  const providerInstances = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
  if ("sourceId" in input) return yield* usageLimitSources.consumeResetCredit(input);
  const instance = yield* providerInstances.getInstance(input.instanceId);
  if (instance === undefined || !instance.enabled) {
    return yield* new ProviderSetupError({
      instanceId: input.instanceId,
      operation: "consume-reset-credit",
      detail: instance ? "This provider is disabled." : "Provider instance not found.",
    });
  }
  if (instance.consumeResetCredit === undefined) {
    return yield* new ProviderSetupError({
      instanceId: input.instanceId,
      operation: "consume-reset-credit",
      detail: "This provider does not bank reset credits.",
    });
  }
  const outcome = yield* instance.consumeResetCredit(input.creditId).pipe(
    Effect.mapError(
      (error) =>
        new ProviderSetupError({
          instanceId: input.instanceId,
          operation: "consume-reset-credit",
          detail: error.detail,
          cause: error,
        }),
    ),
  );
  return { outcome };
});

type Handler = (input: any, caller: Caller) => Effect.Effect<unknown, unknown, any>;

/** Runs `use` with service `tag`. */
const withService = <S, A, E, R>(tag: any, use: (service: S) => Effect.Effect<A, E, R>) =>
  Effect.gen(function* () {
    const service: S = yield* tag;
    return yield* use(service);
  });

type Auth = ProviderAuthService.ProviderAuthService["Service"];
type Installation = ProviderInstallation.ProviderInstallation["Service"];
const auth = <A, E, R>(use: (service: Auth) => Effect.Effect<A, E, R>) =>
  withService(ProviderAuthService.ProviderAuthService, use);
const installation = <A, E, R>(use: (service: Installation) => Effect.Effect<A, E, R>) =>
  withService(ProviderInstallation.ProviderInstallation, use);

/** The unary RPCs the bridge answers, by tag. */
const calls: Record<string, Handler> = {
  "server.refreshProviders": (input) => refreshProviders(input),
  "provider.consumeResetCredit": (input) => consumeResetCredit(input),
  "provider.auth.start": (input, caller) =>
    auth((service) => service.start(input, caller.authSessionId)),
  "provider.auth.respond": (input, caller) =>
    auth((service) => service.respond(input, caller.authSessionId)),
  "provider.auth.cancel": (input, caller) =>
    auth((service) => service.cancel(input, caller.authSessionId)),
  "provider.auth.removeMethod": (input) => auth((service) => service.removeMethod(input)),
  "provider.auth.logout": (input) => auth((service) => service.logout(input)),
  "provider.install.start": (input) => installation((service) => service.start(input)),
  "provider.install.cancel": (input) => installation((service) => service.cancel(input)),
  "provider.install.remove": (input) => installation((service) => service.remove(input)),
  "server.reportClientActivity": (input, caller) =>
    withService(BackgroundPolicy.BackgroundPolicy, (policy: BackgroundPolicy.BackgroundPolicy["Service"]) =>
      policy.reportClientActivity(caller.authSessionId, caller.rpcClientId, input),
    ),
};

export type StreamHandler = (input: any, caller: Caller) => Stream.Stream<unknown, unknown, any>;

/** The streaming RPCs the bridge answers, by tag. */
const streams: Record<string, StreamHandler> = {
  "provider.auth.subscribe": (input, caller) =>
    Stream.unwrap(auth((service) => Effect.succeed(service.subscribe(input, caller.authSessionId)))),
  "provider.install.subscribe": (input) =>
    Stream.unwrap(installation((service) => Effect.succeed(service.subscribe(input)))),
};

interface RpcSchemas {
  readonly payload: Schema.Top;
  readonly success: Schema.Top;
  readonly error: Schema.Top;
}

const schemas = (tag: string): RpcSchemas => {
  const found = WsRpcGroup.requests.get(tag) as unknown as
    | {
        readonly payloadSchema: Schema.Top;
        readonly successSchema: Schema.Top & { readonly success?: Schema.Top; readonly error?: Schema.Top };
        readonly errorSchema: Schema.Top;
      }
    | undefined;
  if (found === undefined) throw new RpcError(ErrorCode.methodNotFound, `no RPC ${tag}`);
  // A stream's element and error schemas sit in its success schema (`RpcSchema.Stream`).
  const { success, error } = found.successSchema;
  return success !== undefined && error !== undefined
    ? { payload: found.payloadSchema, success, error }
    : { payload: found.payloadSchema, success: found.successSchema, error: found.errorSchema };
};

const decodePayload = (tag: string, payload: unknown) =>
  Schema.decodeUnknownEffect(Schema.toCodecJson(schemas(tag).payload))(payload).pipe(
    Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `${tag}: ${String(error)}`)),
  );

/**
 * `ProviderAuthService.tryHandlePromptCommand` for a turn whose message is a command: whether it
 * signed the provider out, or why it could not.
 */
export const tryHandlePromptCommand = (input: unknown) =>
  Effect.gen(function* () {
    const exit = yield* Effect.exit(auth((service) => service.tryHandlePromptCommand(input as never)));
    if (Exit.isSuccess(exit)) return { handled: exit.value };
    const error = Cause.findErrorOption(exit.cause);
    if (Option.isSome(error) && error.value instanceof ProviderSetupError) {
      return { failure: error.value.detail };
    }
    return yield* Effect.failCause(exit.cause);
  });

/** A failure encoded with the RPC's error schema, or the cause when it has no such error. */
const encodeFailure = (tag: string, cause: Cause.Cause<unknown>) =>
  Option.match(Cause.findErrorOption(cause), {
    onNone: () => Effect.failCause(cause),
    onSome: (error) =>
      Schema.encodeUnknownEffect(Schema.toCodecJson(schemas(tag).error))(error).pipe(
        Effect.map((encoded) => ({ exit: "failure", error: encoded })),
      ),
  });

/** `rpc.call`: runs the handler, answered with its exit encoded with the RPC's schemas. */
export const call = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const tag = String(fields.method);
    const handler = calls[tag];
    if (handler === undefined) {
      return yield* Effect.fail(new RpcError(ErrorCode.methodNotFound, `no bridge RPC ${tag}`));
    }
    const input = yield* decodePayload(tag, fields.payload);
    const exit = yield* Effect.exit(handler(input, decodeCaller(fields)));
    if (Exit.isSuccess(exit)) {
      return {
        exit: "success",
        value: yield* Schema.encodeUnknownEffect(Schema.toCodecJson(schemas(tag).success))(exit.value),
      };
    }
    return yield* encodeFailure(tag, exit.cause);
  });

/**
 * `rpc.subscribe`: runs the stream, sending each element to `item` encoded, and its end to
 * `end`, until it ends or is interrupted. The payload is checked before it starts.
 */
export const subscribe = (
  fields: Record<string, unknown>,
  item: (value: unknown) => void,
  end: (exit: unknown) => void,
  handlers: Record<string, StreamHandler> = streams,
) =>
  Effect.gen(function* () {
    const tag = String(fields.method);
    const handler = handlers[tag];
    if (handler === undefined) {
      return yield* Effect.fail(new RpcError(ErrorCode.methodNotFound, `no bridge stream ${tag}`));
    }
    const input = yield* decodePayload(tag, fields.payload);
    const encode = Schema.encodeUnknownEffect(Schema.toCodecJson(schemas(tag).success));
    return handler(input, decodeCaller(fields)).pipe(
      Stream.runForEach((value) => encode(value).pipe(Effect.map(item))),
      Effect.exit,
      Effect.flatMap((exit) =>
        Exit.isSuccess(exit)
          ? Effect.sync(() => end({ exit: "success" }))
          : Cause.hasInterruptsOnly(exit.cause)
            ? Effect.void
            : encodeFailure(tag, exit.cause).pipe(
                Effect.map(end),
                Effect.catchCause((cause) =>
                  Effect.sync(() => end({ exit: "defect", defect: Cause.pretty(cause) })),
                ),
              ),
      ),
    );
  });

/** `rpc.clientGone`: a socket closed, so its leases go (`BackgroundPolicy.removeRpcClient`). */
export const clientGone = (fields: Record<string, unknown>) =>
  withService(BackgroundPolicy.BackgroundPolicy, (policy: BackgroundPolicy.BackgroundPolicy["Service"]) => {
    const caller = decodeCaller(fields);
    return policy.removeRpcClient(caller.authSessionId, caller.rpcClientId);
  });

/**
 * `providers.refreshUsage`: a turn of the instance failed on its usage limit, so it reads its
 * limits again, as `ProviderEventIngestor` does once it stored that terminal.
 */
export const refreshUsage = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const instances = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
    const instanceId = ProviderInstanceId.make(String(fields.instanceId ?? ""));
    const instance = yield* instances.getInstance(instanceId);
    if (!instance?.snapshot.refreshUsage) return;
    yield* instance.snapshot.refreshUsage.pipe(Effect.ignoreCause({ log: true }));
  });

const CLAUDE_DRIVER = ProviderDriverKind.make("claudeAgent");

/**
 * `claude.modelCatalog`: the catalog an instance's Claude adapter reads at each turn and steer
 * (`ClaudeDriver`'s `modelCatalog`, scoped to the instance's custom models), for the Rust
 * adapter until the provider snapshot moves to Rust.
 */
export const claudeModelCatalog = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const catalogService = yield* ModelCatalog.ModelCatalog;
    const catalog = resolveClaudeModelCatalog(yield* catalogService.current(CLAUDE_DRIVER));
    const customModels = Array.isArray(fields.customModels)
      ? (fields.customModels as Parameters<typeof scopeClaudeModelCatalog>[1])
      : [];
    return scopeClaudeModelCatalog(catalog, customModels);
  });

/**
 * `claude.usageLimits`: the limits a `rate_limit_event` of the Rust adapter reported, merged
 * into the instance's snapshot as the bridge's adapter does (`onUsageLimits`).
 */
export const applyClaudeUsageLimits = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const instances = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
    const instanceId = ProviderInstanceId.make(String(fields.instanceId ?? ""));
    const instance = yield* instances.getInstance(instanceId);
    if (instance === undefined || typeof fields.update !== "object" || fields.update === null) {
      return;
    }
    yield* instance.snapshot.applyUsageLimits(fields.update as ProviderUsageLimitsReport);
  });

// Antigravity's sessions run in tern-server's ACP adapter (step 18k), while its sign-in,
// installation, profile and model list stay here with the provider registry until step 18o.
// This is what the adapter asks of the registry:
//
// - `antigravity.prepareSpawn {instanceId, leaseId, cwd, threadEnv?}`: a managed instance's
//   spawn, made as upstream's driver makes it (`prepareSpawn` under the sign-in gate's
//   `withProcess`), held under `leaseId` until `antigravity.release`. The answer is
//   `{command, args, env, profileDirectory, authMethod}`.
// - `antigravity.checkVersion {leaseId, version?}`: the driver's handshake check
//   (`runtimeIncompatibility`), which fails with the refusal's detail.
// - `antigravity.defaultModel {instanceId}`: `{model?}`, the catalog's default chat model.
// - Notifications: `antigravity.release {leaseId}`, `antigravity.sessionStarted {instanceId,
//   started, cwd, resumed}`, `antigravity.sessionEvent {instanceId, event, cwd}` and
//   `antigravity.authRequired {instanceId, leaseId?}`.
//
// The registry asks back `antigravity.stopProcess {leaseId}` when a sign-in or sign-out stops
// the processes it lent, and tern-server answers once the agent is gone.
//
// Upstream's driver keeps these steps inside its adapter: `antigravityAdapter.ts` takes what
// the driver passes to `makeAntigravityAdapterV2`, and `antigravityRuntime.ts` stands in for
// the runtime its `makeRuntime` starts, recording the spawn instead (`capturedRuntime`). The
// driver itself runs unchanged.

import type * as AcpSessionRuntime from "@t3tools/provider-acp/server/AcpSessionRuntime";
import type * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import { ProviderDriverKind, type ProviderInstanceId } from "@t3tools/contracts";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Scope from "effect/Scope";
import * as AcpErrors from "effect-acp/errors";

import { ErrorCode, RpcError } from "./protocol.ts";

/** A managed instance's spawn, as its driver gives `makeAntigravityAdapterV2`. */
export interface ManagedSpawner {
  /** The sign-in gate (`AntigravityAuth.withProcess`). */
  readonly withProcess: <A, E, R>(
    stop: Effect.Effect<void>,
    task: Effect.Effect<A, E, R>,
  ) => Effect.Effect<A, unknown, R | Scope.Scope>;
  /** The driver's `makeRuntime`, whose `start` checks the version and taps a sign-in. */
  readonly makeRuntime: (
    input: never,
  ) => Effect.Effect<{ readonly start: () => Effect.Effect<unknown, unknown> }, unknown, Scope.Scope>;
  readonly profileDirectory: string | undefined;
}

/** What a session tells an instance's registry. */
export interface AntigravityHooks {
  readonly onSessionStarted?: (
    started: AcpSessionRuntime.AcpSessionRuntimeStartResult,
    cwd: string,
    session?: { readonly resumed: boolean },
  ) => Effect.Effect<void>;
  readonly onSessionEvent?: (
    event: AcpSessionRuntime.AcpSessionRuntimeEvent,
    cwd: string,
  ) => Effect.Effect<void>;
  readonly defaultModel: Effect.Effect<string | undefined>;
  /** The existing mode's sign-in tap; a managed instance's runs in its driver's `start`. */
  readonly onAuthRequired?: Effect.Effect<void>;
  readonly managed?: ManagedSpawner;
}

const instances = new Map<string, AntigravityHooks>();

/** Registers an instance's hooks for as long as the instance's scope lasts. */
export const registerAntigravityHooks = (instanceId: string, hooks: AntigravityHooks) =>
  Effect.acquireRelease(
    Effect.sync(() => {
      instances.set(instanceId, hooks);
    }),
    () =>
      Effect.sync(() => {
        // A rebuilt instance registers before the one it replaces closes.
        if (instances.get(instanceId) === hooks) instances.delete(instanceId);
      }),
  );

/** The instance's adapter: its sessions run in tern-server, which never opens one here. */
export const rustSessionAdapter = (
  instanceId: ProviderInstanceId,
): ProviderAdapter.ProviderAdapterV2["Service"] => {
  const elsewhere = Effect.die(new Error("Antigravity sessions run in tern-server"));
  return {
    instanceId,
    driver: ProviderDriverKind.make("antigravity"),
    checksVersionAtHandshake: true,
    getCapabilities: () => elsewhere,
    planSelectionTransition: () => elsewhere,
    openSession: () => elsewhere,
  };
};

const CAPTURE = "ternSpawnCapture";

/** What the stand-in runtime records, and the handshake it answers `start` with. */
interface SpawnCapture {
  spawn?: AcpSessionRuntime.AcpSpawnInput;
  authMethod?: string;
  initialize: Effect.Effect<unknown, AcpErrors.AcpError>;
}

/**
 * `makeAntigravityAcpRuntime` for a spawn tern-server runs: a runtime that records the spawn
 * and the sign-in method, and whose handshake is the one tern-server's agent made. `undefined`
 * for every other runtime, which upstream's starts.
 */
export const capturedRuntime = (input: object) => {
  const capture = (input as Record<string, unknown>)[CAPTURE] as SpawnCapture | undefined;
  if (capture === undefined) return undefined;
  const { spawn, authMethod } = input as {
    readonly spawn: AcpSessionRuntime.AcpSpawnInput;
    readonly authMethod: string;
  };
  capture.spawn = spawn;
  capture.authMethod = authMethod;
  return {
    initialize: () => Effect.suspend(() => capture.initialize),
    start: () => Effect.succeed(undefined),
  };
};

interface Lease {
  readonly scope: Scope.Closeable;
  readonly start: () => Effect.Effect<unknown, unknown>;
  readonly capture: SpawnCapture;
}

const leases = new Map<string, Lease>();
const preparing = new Set<string>();
const releasedWhilePreparing = new Set<string>();

const failed = (detail: string, tag?: string) =>
  new RpcError(ErrorCode.failed, detail, tag === undefined ? undefined : { _tag: tag });

/** The failure's detail, as upstream's adapter shows it (`AcpTransportError.detail`). */
const failure = (cause: Cause.Cause<unknown>): RpcError => {
  const error = Cause.squash(cause) as {
    readonly _tag?: string;
    readonly detail?: string;
    readonly message?: string;
  };
  if (error instanceof RpcError) return error;
  return failed(error?.detail ?? error?.message ?? String(error), error?._tag);
};

const text = (value: unknown) => (typeof value === "string" ? value : "");

const stringRecord = (value: unknown): Record<string, string> | undefined =>
  typeof value === "object" && value !== null && !Array.isArray(value)
    ? Object.fromEntries(
        Object.entries(value).filter((entry): entry is [string, string] => typeof entry[1] === "string"),
      )
    : undefined;

/** `antigravity.prepareSpawn`. `stopProcess` asks tern-server to end the lease's agent. */
export const prepareSpawn = (
  fields: Record<string, unknown>,
  stopProcess: (leaseId: string) => Effect.Effect<void>,
) =>
  Effect.gen(function* () {
    const instanceId = text(fields.instanceId);
    const leaseId = text(fields.leaseId);
    const managed = instances.get(instanceId)?.managed;
    if (managed === undefined) {
      return yield* Effect.fail(failed(`no managed Antigravity instance ${instanceId}`));
    }
    if (leases.has(leaseId) || preparing.has(leaseId)) {
      return yield* Effect.fail(failed(`the Antigravity lease ${leaseId} is taken`));
    }
    const threadEnv = stringRecord(fields.threadEnv);
    const capture: SpawnCapture = {
      initialize: Effect.die(new Error("no handshake to check yet")),
    };
    const scope = yield* Scope.make();
    preparing.add(leaseId);
    // As the adapter's `makeRuntime` does: the sign-in gate holds the process until the scope
    // closes, and stopping it stops the agent tern-server runs.
    const exit = yield* managed
      .withProcess(
        stopProcess(leaseId).pipe(Effect.andThen(Scope.close(scope, Exit.void))),
        managed.makeRuntime({
          cwd: text(fields.cwd),
          mcpServers: [],
          ...(threadEnv === undefined ? {} : { processEnvironment: threadEnv }),
          [CAPTURE]: capture,
        } as never),
      )
      .pipe(
        Effect.provideService(Scope.Scope, scope),
        Effect.exit,
        // tern-server cancelled the ask: nothing will use the lease.
        Effect.onInterrupt(() =>
          Effect.sync(() => {
            preparing.delete(leaseId);
            releasedWhilePreparing.delete(leaseId);
          }).pipe(Effect.andThen(Scope.close(scope, Exit.void))),
        ),
      );
    preparing.delete(leaseId);
    const released = releasedWhilePreparing.delete(leaseId);
    const spawn = capture.spawn;
    if (Exit.isFailure(exit) || released || spawn === undefined) {
      yield* Scope.close(scope, Exit.void);
      if (Exit.isFailure(exit)) return yield* Effect.fail(failure(exit.cause));
      return yield* Effect.fail(
        failed(released ? "the Antigravity lease ended while it was prepared" : "Antigravity prepared no spawn"),
      );
    }
    leases.set(leaseId, { scope, start: exit.value.start, capture });
    // The lease ends with its scope, whether tern-server released it or the gate stopped it.
    yield* Scope.addFinalizer(
      scope,
      Effect.sync(() => {
        if (leases.get(leaseId)?.scope === scope) leases.delete(leaseId);
      }),
    );
    return {
      command: spawn.command,
      args: spawn.args,
      env: stringRecord(spawn.env) ?? {},
      profileDirectory: managed.profileDirectory ?? "",
      authMethod: capture.authMethod ?? "",
    };
  });

/** `antigravity.checkVersion`: the driver's `start` on the version tern-server's agent reported. */
export const checkVersion = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const lease = leases.get(text(fields.leaseId));
    if (lease === undefined) return yield* Effect.fail(failed(`no Antigravity lease ${text(fields.leaseId)}`));
    const version = text(fields.version);
    lease.capture.initialize = Effect.succeed({
      protocolVersion: 1,
      ...(version ? { agentInfo: { name: "antigravity", version } } : {}),
    });
    const exit = yield* Effect.exit(lease.start());
    if (Exit.isFailure(exit)) return yield* Effect.fail(failure(exit.cause));
    return null;
  });

/** `antigravity.release`. A lease still being prepared ends once it is. */
export const release = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const leaseId = text(fields.leaseId);
    const lease = leases.get(leaseId);
    if (lease === undefined) {
      if (preparing.has(leaseId)) releasedWhilePreparing.add(leaseId);
      return;
    }
    yield* Scope.close(lease.scope, Exit.void);
  });

/** `antigravity.authRequired`: a start that needed a sign-in, told as upstream's `start` tells it. */
export const authRequired = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const hooks = instances.get(text(fields.instanceId));
    if (hooks?.onAuthRequired !== undefined) return yield* hooks.onAuthRequired;
    const lease = leases.get(text(fields.leaseId));
    if (lease === undefined) return;
    // The managed driver's `start` taps a sign-in error; this one fails as agy does.
    lease.capture.initialize = Effect.fail(
      new AcpErrors.AcpRequestError({ code: -32000, errorMessage: "Authentication required" }),
    );
    yield* Effect.ignore(lease.start());
  });

/** `antigravity.sessionStarted`: `onSessionStarted`, after each start of a session. */
export const sessionStarted = (fields: Record<string, unknown>) =>
  Effect.suspend(
    () =>
      instances
        .get(text(fields.instanceId))
        ?.onSessionStarted?.(fields.started as never, text(fields.cwd), {
          resumed: fields.resumed === true,
        }) ?? Effect.void,
  );

/** `antigravity.sessionEvent`: `onSessionEvent`, for the configuration options and commands. */
export const sessionEvent = (fields: Record<string, unknown>) =>
  Effect.suspend(
    () =>
      instances.get(text(fields.instanceId))?.onSessionEvent?.(fields.event as never, text(fields.cwd)) ??
      Effect.void,
  );

/** `antigravity.defaultModel`. */
export const defaultModel = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const hooks = instances.get(text(fields.instanceId));
    const model = hooks === undefined ? undefined : yield* hooks.defaultModel;
    return model === undefined ? {} : { model };
  });

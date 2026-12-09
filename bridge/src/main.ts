// tern's provider bridge: upstream's provider adapters, unchanged, behind
// JSON-RPC on stdin and stdout. tern-server starts it and is its only peer;
// docs/server-orchestration.md ("Provider bridge") describes the protocol.
// Logs go to stderr.

import { execFileSync } from "node:child_process";

import {
  AgentFeedbackMode,
  CheckpointId,
  MessageId,
  ModelSelection,
  NodeId,
  OrchestrationV2AppThread,
  OrchestrationV2ConversationMessage,
  OrchestrationV2HistoricalMessage,
  OrchestrationV2ProviderCapabilities,
  OrchestrationV2ProviderSession,
  OrchestrationV2ProviderThread,
  OrchestrationV2ProviderTurn,
  OrchestrationV2Subagent,
  ProviderApprovalDecision,
  ProviderInstanceId,
  ProviderSessionId,
  ProviderTurnId,
  ProviderUserInputAnswers,
  RunAttemptId,
  RunId,
  RuntimeRequestId,
  ServerProvider,
  ThreadId,
} from "@t3tools/contracts";
import {
  ProviderAdapterV2Error,
  ProviderAdapterV2Event,
  ProviderAdapterV2RuntimePolicy,
  ProviderAdapterV2TurnMessage,
  type ProviderAdapterV2SessionRuntime,
} from "@t3tools/provider-core/server/ProviderAdapter";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import { makeProviderFailure } from "@t3tools/provider-core/server/failure";
import * as Cause from "effect/Cause";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";
import * as Ref from "effect/Ref";
import * as Scope from "effect/Scope";
import * as Stream from "effect/Stream";

import * as NodeServices from "@effect/platform-node/NodeServices";
import { fixPath } from "#upstream/apps/server/src/os-jank.ts";

import {
  type HostInput,
  makeHostLayer,
  makeSettingsFeed,
  ProviderInstanceRegistry,
  type SettingsFeed,
  watchSettings,
} from "./host.ts";
import { textGenerationMethods } from "./textGeneration.ts";
import * as Providers from "./providers.ts";
import * as Devices from "./devices.ts";
import { makeSourceControlRuntime, sourceControlMethods, sourceControlStreams } from "./sourceControl.ts";
import * as Mcp from "./mcp.ts";
import * as Antigravity from "./antigravitySessions.ts";
import { ErrorCode, Peer, PROTOCOL_VERSION, RpcError } from "./protocol.ts";

const log = (message: string) => process.stderr.write(`${message}\n`);

// stdout carries JSON-RPC, so what upstream prints through console, Effect's
// default logger among it, goes to stderr instead.
console.log = console.error;
console.info = console.error;
console.debug = console.error;

/** The upstream commit this bridge runs: stamped into a bundle, else read from the checkout. */
const baseline = (): string => {
  const stamped = process.env.TERN_BRIDGE_BASELINE;
  if (stamped) return stamped;
  const upstream = process.env.TERN_UPSTREAM_DIR;
  if (!upstream) return "unknown";
  try {
    return execFileSync("git", ["-C", upstream, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  } catch {
    return "unknown";
  }
};

// Inputs are decoded with upstream's schemas through their JSON codecs, as
// upstream's RPC does, so dates and defaults read as the adapters expect.
// Answers and events are encoded the same way. Fields are those of the interfaces in
// `packages/provider-core/src/server/ProviderAdapter.ts`.
const ProviderThread = OrchestrationV2ProviderThread;
const Optional = Schema.optional;

const TurnInput = Schema.Struct({
  agentFeedback: Optional(AgentFeedbackMode),
  appThread: OrchestrationV2AppThread,
  threadId: ThreadId,
  runId: RunId,
  runOrdinal: Schema.Number,
  nativeThreadHasTurns: Optional(Schema.Boolean),
  providerTurnOrdinal: Schema.Number,
  restartContinuationOfRunId: Optional(RunId),
  resume: Optional(Schema.Literal(true)),
  attemptId: RunAttemptId,
  rootNodeId: NodeId,
  providerThread: ProviderThread,
  message: ProviderAdapterV2TurnMessage,
  inlineContextLength: Optional(Schema.Number),
  modelSelection: ModelSelection,
  runtimePolicy: ProviderAdapterV2RuntimePolicy,
  appContext: Optional(
    Schema.Array(
      Schema.Struct({ key: Schema.String, text: Schema.String, updatedAt: Optional(Schema.String) }),
    ),
  ),
});

const { message: _message, resume: _resume, ...turnFields } = TurnInput.fields;
const ResumeTurnInput = Schema.Struct({ ...turnFields, messageId: MessageId });

const RollbackTarget = Schema.Union([
  Schema.Struct({
    type: Schema.Literal("thread_start"),
    checkpointId: CheckpointId,
    appRunOrdinal: Schema.Literal(0),
  }),
  Schema.Struct({
    type: Schema.Literal("provider_turn"),
    checkpointId: CheckpointId,
    appRunOrdinal: Schema.Number,
    providerTurn: OrchestrationV2ProviderTurn,
    message: Optional(
      Schema.Struct({
        role: OrchestrationV2ConversationMessage.fields.role,
        text: OrchestrationV2ConversationMessage.fields.text,
        attachments: OrchestrationV2ConversationMessage.fields.attachments,
      }),
    ),
  }),
]);

/** One session runtime operation: its input and whether every runtime has it. */
interface Operation {
  readonly name: keyof ProviderAdapterV2SessionRuntime;
  readonly input: Schema.Top;
  /** Encodes the answer; plain JSON when absent. */
  readonly output?: Schema.Top;
}

const SnapshotOutput = Schema.Struct({
  providerThread: ProviderThread,
  messages: Schema.Array(OrchestrationV2ConversationMessage),
  reasoningMessageIds: Optional(Schema.Array(Schema.String)),
  runtimeRequests: Schema.Array(Schema.Unknown),
  providerPayload: Optional(Schema.Unknown),
});

const operations: Record<string, Operation> = {
  "thread.ensure": {
    name: "ensureThread",
    input: Schema.Struct({
      threadId: ThreadId,
      title: Optional(Schema.String),
      modelSelection: ModelSelection,
      runtimePolicy: ProviderAdapterV2RuntimePolicy,
      providerSessionId: Optional(ProviderSessionId),
      existingProviderThread: Optional(ProviderThread),
      forceNewNativeThread: Optional(Schema.Boolean),
    }),
    output: ProviderThread,
  },
  "thread.resume": {
    name: "resumeThread",
    input: Schema.Struct({
      providerThread: ProviderThread,
      threadId: Optional(ThreadId),
      modelSelection: Optional(ModelSelection),
      runtimePolicy: Optional(ProviderAdapterV2RuntimePolicy),
      importedNativeSession: Optional(Schema.Boolean),
    }),
    output: ProviderThread,
  },
  "thread.injectHistory": {
    name: "injectHistory",
    input: Schema.Struct({
      providerThread: ProviderThread,
      messages: Schema.Array(OrchestrationV2HistoricalMessage),
      context: Schema.String,
    }),
  },
  "thread.compact": { name: "compactThread", input: TurnInput },
  "thread.readSnapshot": {
    name: "readThreadSnapshot",
    input: Schema.Struct({ providerThread: ProviderThread }),
    output: SnapshotOutput,
  },
  "thread.rollback": {
    name: "rollbackThread",
    input: Schema.Struct({
      providerThread: ProviderThread,
      target: RollbackTarget,
      providerThreadTurns: Schema.Array(OrchestrationV2ProviderTurn),
    }),
    output: SnapshotOutput,
  },
  "thread.fork": {
    name: "forkThread",
    input: Schema.Struct({
      sourceProviderThread: ProviderThread,
      sourceProviderTurns: Optional(Schema.Array(OrchestrationV2ProviderTurn)),
      providerTurnId: Optional(ProviderTurnId),
      targetThreadId: ThreadId,
      ownerNodeId: Optional(NodeId),
      modelSelection: Optional(ModelSelection),
      runtimePolicy: Optional(ProviderAdapterV2RuntimePolicy),
    }),
    output: ProviderThread,
  },
  "thread.applyModelSelection": {
    name: "applyModelSelection",
    input: Schema.Struct({ providerThread: ProviderThread, modelSelection: ModelSelection }),
  },
  "thread.applyTitle": {
    name: "applyThreadTitle",
    input: Schema.Struct({ providerThread: ProviderThread, title: Schema.String }),
  },
  "thread.unload": {
    name: "unloadThread",
    input: Schema.Struct({
      providerThread: ProviderThread,
      awaitClosed: Optional(Schema.Boolean),
      archive: Optional(Schema.Boolean),
    }),
  },
  "thread.nativeTurnKept": {
    name: "nativeTurnKept",
    input: Schema.Struct({ providerThread: ProviderThread, nativeTurnId: Schema.String }),
  },
  "turn.start": { name: "startTurn", input: TurnInput },
  "turn.resume": { name: "resumeTurn", input: ResumeTurnInput },
  "turn.steer": {
    name: "steerTurn",
    input: Schema.Struct({
      threadId: ThreadId,
      runId: RunId,
      providerThread: ProviderThread,
      providerTurnId: ProviderTurnId,
      message: ProviderAdapterV2TurnMessage,
      modelSelection: Optional(ModelSelection),
      appContext: TurnInput.fields.appContext,
    }),
  },
  "turn.interrupt": {
    name: "interruptTurn",
    input: Schema.Struct({
      providerThread: ProviderThread,
      providerTurnId: ProviderTurnId,
      requestRuntimeRestart: Optional(Schema.Boolean),
    }),
  },
  "runtimeRequest.respond": {
    name: "respondToRuntimeRequest",
    input: Schema.Struct({
      requestId: RuntimeRequestId,
      decision: Optional(ProviderApprovalDecision),
      feedback: Optional(Schema.String),
      answers: Optional(ProviderUserInputAnswers),
    }),
  },
  "task.stop": {
    name: "stopTask",
    input: Schema.Struct({ providerThread: ProviderThread, taskId: Schema.String }),
  },
  "tasks.await": {
    name: "awaitBackgroundTasks",
    input: Schema.Struct({
      providerThread: ProviderThread,
      taskIds: Schema.Array(Schema.String),
      awaited: Schema.Boolean,
    }),
  },
  "subagent.stop": {
    name: "stopSubagent",
    input: Schema.Struct({
      providerThread: ProviderThread,
      nativeTaskId: Schema.String,
      requestedAt: Optional(OrchestrationV2Subagent.fields.startedAt),
    }),
  },
  "feedback.upload": {
    name: "uploadFeedback",
    input: Schema.Struct({ providerThread: ProviderThread, reason: Optional(Schema.String) }),
  },
};

const OpenSessionInput = Schema.Struct({
  threadId: ThreadId,
  providerSessionId: ProviderSessionId,
  modelSelection: ModelSelection,
  runtimePolicy: ProviderAdapterV2RuntimePolicy,
  /** Read once at open; Rust opens again when the lab flag changes. */
  promptSuggestions: Optional(Schema.Boolean),
  // Exact keys, as the adapter's input has them: JSON never carries undefined.
  resumeFromSession: Schema.optionalKey(OrchestrationV2ProviderSession),
  initialNativeThreadId: Schema.optionalKey(Schema.String),
  initialProviderItemIdentityVersion: Schema.optionalKey(Schema.Literal(2)),
});

interface OpenSession {
  readonly runtime: ProviderAdapterV2SessionRuntime;
  readonly scope: Scope.Closeable;
}

/** The operations that start a turn, whose failures carry the text a person sees. */
const TURN_STARTS = new Set(["turn.start", "turn.resume", "thread.compact"]);

const encodeEvent = Schema.encodeUnknownEffect(Schema.toCodecJson(ProviderAdapterV2Event));
const encodeAdapterError = Schema.encodeUnknownSync(Schema.toCodecJson(ProviderAdapterV2Error));

const OUTCOME_UNKNOWN_TAGS = new Set(["CodexAppServerUnresponsiveError"]);

const outcomeUnknown = (error: unknown, seen = new Set<unknown>()): boolean => {
  if (typeof error !== "object" || error === null || seen.has(error)) return false;
  seen.add(error);
  const candidate = error as { readonly _tag?: unknown; readonly cause?: unknown };
  return (
    (typeof candidate._tag === "string" && OUTCOME_UNKNOWN_TAGS.has(candidate._tag)) ||
    outcomeUnknown(candidate.cause, seen)
  );
};

/** A failure as JSON-RPC: adapter errors carry their encoded form as `data`. */
const toRpcError = (cause: Cause.Cause<unknown>): RpcError => {
  const failure = Cause.findErrorOption(cause);
  if (failure._tag === "Some" && failure.value instanceof RpcError) return failure.value;
  if (failure._tag === "Some") {
    const error = failure.value as { readonly _tag?: string; readonly message?: string };
    let data: unknown;
    try {
      data = encodeAdapterError(error);
    } catch {
      data = { _tag: error._tag, message: error.message };
    }
    // `Schema.Defect()` flattens nested error causes, so preserve outcome uncertainty explicitly.
    if (outcomeUnknown(error) && typeof data === "object" && data !== null && !Array.isArray(data)) {
      data = { ...(data as Record<string, unknown>), outcomeUnknown: true };
    }
    return new RpcError(ErrorCode.failed, error.message ?? String(error._tag), data);
  }
  if (Cause.hasInterruptsOnly(cause)) return new RpcError(ErrorCode.cancelled, "interrupted");
  return new RpcError(ErrorCode.internal, Cause.pretty(cause));
};

const invalidParams = (method: string, error: unknown) =>
  new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`);

const main = async () => {
  // As upstream's server does at start: HOME from the account when unset, and
  // the login shell's PATH first, so the CLIs the user's shell finds (gh, glab,
  // claude, codex) are found when tern starts from Finder. The provider
  // registry reads the login shell again on each refresh, as upstream's does.
  await Effect.runPromise(fixPath().pipe(Effect.provide(NodeServices.layer)));
  log(`PATH ${process.env.PATH ?? ""}`);
  let runtime: ManagedRuntime.ManagedRuntime<any, never> | undefined;
  let feed: SettingsFeed | undefined;
  let sourceControl: ReturnType<typeof makeSourceControlRuntime> | undefined;
  let mcp: ReturnType<typeof Mcp.makeMcpServer> | undefined;
  let deviceHub: ReturnType<typeof Devices.makeDeviceHub> | undefined;
  const sessions = new Map<string, OpenSession>();
  /** Streams Rust subscribed to (`rpc.subscribe`), by its id. */
  const subscriptions = new Map<string, AbortController>();
  /** Continuation offers waiting for Rust, by id. */
  const offers = new Map<string, ProviderContinuationRequests.ProviderContinuationRequest>();
  // What Antigravity's sessions in tern-server tell the registry, applied in the order sent.
  let antigravityTold: Promise<unknown> = Promise.resolve();
  const antigravityNotifications: Record<
    string,
    (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown>
  > = {
    "antigravity.release": Antigravity.release,
    "antigravity.sessionStarted": Antigravity.sessionStarted,
    "antigravity.sessionEvent": Antigravity.sessionEvent,
    "antigravity.authRequired": Antigravity.authRequired,
  };
  let nextOffer = 1;

  const run = <A>(effect: Effect.Effect<A, unknown, any>, signal?: AbortSignal): Promise<A> => {
    if (runtime === undefined) {
      return Promise.reject(new RpcError(ErrorCode.internal, "initialize first"));
    }
    return runtime.runPromiseExit(effect, { signal }).then((exit) => {
      if (Exit.isSuccess(exit)) return exit.value;
      throw toRpcError(exit.cause);
    });
  };

  const decode = <S extends Schema.Top>(method: string, schema: S, params: unknown) =>
    Schema.decodeUnknownEffect(Schema.toCodecJson(schema))(params).pipe(
      Effect.mapError((error) => invalidParams(method, error)),
    ) as Effect.Effect<S["Type"], RpcError>;

  const instance = (instanceId: unknown) =>
    Effect.gen(function* () {
      const registry = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
      const id = yield* Schema.decodeUnknownEffect(Schema.toCodecJson(ProviderInstanceId))(instanceId).pipe(
        Effect.mapError((error) => invalidParams("instanceId", error)),
      );
      const found = yield* registry.getInstance(id);
      if (found === undefined) {
        return yield* Effect.fail(new RpcError(ErrorCode.failed, `no provider instance ${id}`));
      }
      return found;
    });

  const session = (sessionId: unknown): OpenSession => {
    const open = typeof sessionId === "string" ? sessions.get(sessionId) : undefined;
    if (open === undefined) throw new RpcError(ErrorCode.failed, `no open session ${String(sessionId)}`);
    return open;
  };

  const peer: Peer = new Peer({
    input: process.stdin,
    output: process.stdout,
    onNotification: (method, params) => {
      const fields = (params ?? {}) as Record<string, unknown>;
      switch (method) {
        case "settings.changed":
          if (feed !== undefined) {
            void run(feed.set(fields.settings)).catch((error) =>
              log(`settings.changed: ${String(error)}`),
            );
          }
          return;
        case "rpc.unsubscribe": {
          const id = String(fields.streamId);
          subscriptions.get(id)?.abort();
          subscriptions.delete(id);
          return;
        }
        case "rpc.clientGone":
          void run(Providers.clientGone(fields)).catch(() => undefined);
          return;
        case "providers.refreshUsage":
          void run(Providers.refreshUsage(fields)).catch(() => undefined);
          return;
        // What became of an offer (`ProviderContinuationService`): dropped, its run ended
        // before it started, or done with.
        case "continuation.clear":
        case "continuation.endedWithoutStart":
        case "continuation.release": {
          const id = String(fields.offerId);
          const offer = offers.get(id);
          offers.delete(id);
          if (offer === undefined || method === "continuation.release") return;
          const callback =
            method === "continuation.endedWithoutStart"
              ? offer.onRunEndedWithoutStarting
              : offer.clearIfCurrent ??
                (offer.dispatchIfCurrent === undefined
                  ? undefined
                  : () => offer.dispatchIfCurrent!(Effect.void).pipe(Effect.asVoid));
          if (callback !== undefined) void run(callback()).catch(() => undefined);
          return;
        }
        case "antigravity.release":
        case "antigravity.sessionStarted":
        case "antigravity.sessionEvent":
        case "antigravity.authRequired": {
          const tell = antigravityNotifications[method]!(fields);
          antigravityTold = antigravityTold
            .then(() => run(tell))
            .catch((error) => log(`${method}: ${String(error)}`));
          return;
        }
        default:
          log(`unknown notification ${method}`);
      }
    },
    onRequest: async (method, params, signal) => {
      const fields = (params ?? {}) as Record<string, unknown>;
      switch (method) {
        case "initialize": {
          if (runtime !== undefined) throw new RpcError(ErrorCode.failed, "already initialized");
          const input = fields as unknown as HostInput;
          const settingsFeed = Effect.runSync(
            makeSettingsFeed(input.settings).pipe(
              Effect.mapError((error) => invalidParams("initialize settings", error)),
            ),
          );
          feed = settingsFeed;
          const current = Effect.runSync(Ref.get(settingsFeed.current));
          const ask = (askMethod: string, askParams: unknown) => peer.request(askMethod, askParams);
          const layer = Layer.mergeAll(
            Providers.makeProvidersLayer(ask),
            Devices.makeDevicesLayer(settingsFeed, ask),
          ).pipe(
            Layer.provideMerge(makeHostLayer(input, settingsFeed, ask, current)),
          );
          runtime = ManagedRuntime.make(layer as Layer.Layer<any, never, never>);
          const main = runtime;
          sourceControl = makeSourceControlRuntime(
            input,
            settingsFeed,
            (askMethod, askParams, askSignal) => peer.request(askMethod, askParams, askSignal),
            (tag) => main.runPromise(Effect.gen(function* () {
              return yield* tag;
            })),
          );
          const scRuntime = sourceControl;
          mcp = Mcp.makeMcpServer(ask, () => main, () => scRuntime.get());
          deviceHub = Devices.makeDeviceHub(() => main);
          await run(Effect.void);
          void run(watchSettings(settingsFeed)).catch((error) => {
            if (!(error instanceof RpcError && error.code === ErrorCode.cancelled)) {
              log(`settings watch ended: ${String(error)}`);
            }
          });
          void run(drainContinuations()).catch(() => undefined);
          void run(
            Providers.followProviders((providers) => peer.notify("providers.changed", { providers })),
          ).catch(() => undefined);
          return { protocolVersion: PROTOCOL_VERSION, baseline: baseline(), pid: process.pid };
        }
        case "shutdown": {
          for (const open of sessions.values()) {
            await run(Scope.close(open.scope, Exit.void)).catch(() => undefined);
          }
          sessions.clear();
          await mcp?.dispose().catch(() => undefined);
          await deviceHub?.dispose().catch(() => undefined);
          await sourceControl?.dispose().catch(() => undefined);
          return null;
        }
        case "mcp.address":
          if (mcp === undefined) throw new RpcError(ErrorCode.internal, "initialize first");
          return mcp.address(fields.secret);
        case "deviceHub.address":
          if (deviceHub === undefined) throw new RpcError(ErrorCode.internal, "initialize first");
          return deviceHub.address(fields.secret);
        case "devices.closeThread":
          return run(Devices.closeThread(fields), signal);
        case "mcpSessions.prepare":
          return run(Mcp.prepareSession(fields), signal);
        case "mcpSessions.clear":
          return run(Mcp.clearSession(fields), signal);
        case "providers.current":
          return run(Providers.currentProviders, signal);
        case "rpc.call":
          return run(Providers.call(fields), signal);
        case "rpc.subscribe": {
          const streamId = String(fields.streamId);
          const controller = new AbortController();
          // A Git action runs in the source control runtime, the rest in the main one.
          const inSourceControl = sourceControlStreams[String(fields.method)] !== undefined;
          if (inSourceControl && sourceControl === undefined) {
            throw new RpcError(ErrorCode.internal, "initialize first");
          }
          const runIn = <A>(effect: Effect.Effect<A, unknown, any>, abort?: AbortSignal) =>
            inSourceControl
              ? sourceControl!
                  .get()
                  .runPromiseExit(effect, { signal: abort })
                  .then((exit) => {
                    if (Exit.isSuccess(exit)) return exit.value;
                    throw toRpcError(exit.cause);
                  })
              : run(effect, abort);
          // The payload is checked before the answer; the stream then runs on its own.
          const stream = await runIn(
            Providers.subscribe(
              fields,
              (item) => peer.notify("rpc.item", { streamId, item }),
              (exit) => {
                subscriptions.delete(streamId);
                peer.notify("rpc.end", { streamId, ...(exit as object) });
              },
              ...(inSourceControl ? [sourceControlStreams] : []),
            ),
            signal,
          );
          subscriptions.set(streamId, controller);
          void runIn(stream, controller.signal).catch(() => undefined);
          return null;
        }
        case "provider.list":
          return run(
            Effect.gen(function* () {
              const registry = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
              const instances = yield* registry.listInstances;
              const snapshots = yield* Effect.forEach(instances, (found) => found.snapshot.getSnapshot);
              const unavailable = yield* registry.listUnavailable;
              return yield* Schema.encodeUnknownEffect(Schema.toCodecJson(Schema.Array(ServerProvider)))([
                ...snapshots,
                ...unavailable,
              ]);
            }),
            signal,
          );
        case "provider.capabilities":
          return run(
            Effect.gen(function* () {
              const found = yield* instance(fields.instanceId);
              const capabilities = yield* found.orchestrationAdapter.getCapabilities();
              return yield* Schema.encodeUnknownEffect(Schema.toCodecJson(OrchestrationV2ProviderCapabilities))(capabilities);
            }),
            signal,
          );
        case "provider.tryHandlePromptCommand":
          return run(Providers.tryHandlePromptCommand(fields.input), signal);
        case "provider.planSelectionTransition":
          return run(
            Effect.gen(function* () {
              const found = yield* instance(fields.instanceId);
              return yield* found.orchestrationAdapter.planSelectionTransition(fields.input as never);
            }),
            signal,
          );
        case "session.open":
          return run(
            Effect.gen(function* () {
              const found = yield* instance(fields.instanceId);
              const input = yield* decode(method, OpenSessionInput, fields.input);
              const { promptSuggestions, ...rest } = input;
              const scope = yield* Scope.make();
              const opened = yield* found.orchestrationAdapter
                .openSession({
                  ...rest,
                  ...(promptSuggestions === undefined
                    ? {}
                    : { promptSuggestions: Effect.succeed(promptSuggestions) }),
                })
                .pipe(Scope.provide(scope), Effect.onError(() => Scope.close(scope, Exit.void)));
              const sessionId = opened.providerSessionId;
              sessions.set(sessionId, { runtime: opened, scope });
              yield* opened.events.pipe(
                Stream.runForEach((event) =>
                  encodeEvent(event).pipe(
                    Effect.map((encoded) => peer.notify("session.event", { sessionId, event: encoded })),
                    Effect.catch((error) => Effect.sync(() => log(`unencodable event: ${String(error)}`))),
                  ),
                ),
                Effect.exit,
                Effect.flatMap((exit) =>
                  Effect.sync(() => {
                    if (sessions.get(sessionId)?.scope !== scope) return;
                    sessions.delete(sessionId);
                    peer.notify("session.ended", {
                      sessionId,
                      ...(Exit.isFailure(exit) && !Cause.hasInterruptsOnly(exit.cause)
                        ? { error: toRpcError(exit.cause).toJSON() }
                        : {}),
                    });
                  }),
                ),
                Effect.forkIn(scope),
              );
              return {
                sessionId,
                providerSession: yield* Schema.encodeUnknownEffect(Schema.toCodecJson(OrchestrationV2ProviderSession))(
                  opened.providerSession,
                ),
                canResumeAfterRestart: opened.canResumeAfterRestart ?? true,
                backgroundTasksEndWithProcess: opened.backgroundTasksEndWithProcess === true,
                operations: [
                  ...Object.entries(operations)
                    .filter(([, operation]) => typeof opened[operation.name] === "function")
                    .map(([name]) => name),
                  ...(opened.mcpSignIn === undefined ? [] : ["session.mcpSignIn"]),
                ],
              };
            }),
            signal,
          );
        case "antigravity.prepareSpawn":
          return run(
            Antigravity.prepareSpawn(fields, (leaseId) =>
              // The sign-in gate waits for the agent to end, as it waits for its own process.
              Effect.tryPromise(() => peer.request("antigravity.stopProcess", { leaseId })).pipe(
                Effect.timeout("10 seconds"),
                Effect.catch((error) =>
                  Effect.sync(() => log(`antigravity.stopProcess: ${String(error)}`)),
                ),
              ),
            ),
            signal,
          );
        case "antigravity.checkVersion":
          return run(Antigravity.checkVersion(fields), signal);
        case "antigravity.defaultModel":
          return run(Antigravity.defaultModel(fields), signal);
        case "session.mcpSignIn": {
          // `McpSignIn` in upstream's server: Rust found the session; this runs its sign-in.
          const signIn = session(fields.sessionId).runtime.mcpSignIn;
          if (signIn === undefined) {
            throw new RpcError(ErrorCode.unsupported, "the session has no MCP sign-in");
          }
          return run(
            Effect.gen(function* () {
              const providerThread = yield* decode(method, ProviderThread, fields.providerThread);
              const server = String(fields.server);
              if (fields.operation === "start") {
                const { authorizationUrl } = yield* signIn.start({ providerThread, server });
                return { authorizationUrl };
              }
              yield* signIn.complete({
                providerThread,
                server,
                callbackUrl: String(fields.callbackUrl),
              });
              return null;
            }).pipe(
              // The sign-in's own error keeps its fields, which the adapter error codec drops.
              Effect.mapError((error: any) =>
                error?._tag === "ProviderMcpSignInError"
                  ? new RpcError(ErrorCode.failed, String(error.message), {
                      _tag: error._tag,
                      server: error.server,
                      detail: error.detail,
                    })
                  : error,
              ),
            ),
            signal,
          );
        }
        case "continuation.dispatchIfCurrent": {
          // A guarded offer dispatches inside its adapter's check: Rust runs the dispatch when
          // asked back, and the answer says whether it ran.
          const id = String(fields.offerId);
          const offer = offers.get(id);
          if (offer?.dispatchIfCurrent === undefined) return { dispatched: false };
          const dispatched = await run(
            offer.dispatchIfCurrent(
              Effect.tryPromise({
                try: () => peer.request("continuation.run", { offerId: id }),
                catch: (error) => error,
              }),
            ),
            signal,
          );
          return { dispatched: Option.isSome(dispatched) };
        }
        case "session.contextWindow": {
          // What a turn start asks of the session when the thread's model changed
          // (`contextUsageForHandoff`): whether the usage it measured on the earlier model still
          // holds, and the new model's window.
          const runtime = session(fields.sessionId).runtime;
          return run(
            Effect.gen(function* () {
              const next = yield* decode(method, ModelSelection, fields.modelSelection);
              const previous = yield* decode(method, ModelSelection, fields.previousSelection);
              const cwd = typeof fields.cwd === "string" ? fields.cwd : undefined;
              return {
                reuse: runtime.canReuseContextUsage?.(previous, next) === true,
                window: runtime.getModelContextWindow?.(next, cwd) ?? null,
              };
            }),
            signal,
          );
        }
        case "session.close": {
          const open = session(fields.sessionId);
          // Rust has already removed this session's route. A separate ended notification
          // could arrive after the reply and remove the replacement that reuses this id.
          sessions.delete(String(fields.sessionId));
          await run(Scope.close(open.scope, Exit.void));
          return null;
        }
        default: {
          const sourceControlMethod =
            sourceControlMethods[method] ?? textGenerationMethods[method];
          if (sourceControlMethod !== undefined) {
            if (sourceControl === undefined) throw new RpcError(ErrorCode.internal, "initialize first");
            const exit = await sourceControl
              .get()
              .runPromiseExit(sourceControlMethod(fields), { signal });
            if (Exit.isSuccess(exit)) return exit.value;
            throw toRpcError(exit.cause);
          }
          const operation = operations[method];
          if (operation === undefined) throw new RpcError(ErrorCode.methodNotFound, `unknown method ${method}`);
          const open = session(fields.sessionId);
          const call = open.runtime[operation.name] as
            | ((input: unknown) => Effect.Effect<unknown, unknown>)
            | undefined;
          if (typeof call !== "function") {
            throw new RpcError(ErrorCode.unsupported, `${open.runtime.driver} has no ${method}`);
          }
          let refusal: { readonly cause: unknown } | undefined;
          const answer = run(
            Effect.gen(function* () {
              const input = yield* decode(method, operation.input, fields.input);
              const result = yield* call
                .call(open.runtime, input)
                .pipe(Effect.tapError((cause) => Effect.sync(() => void (refusal = { cause }))));
              if (result === undefined) return null;
              return operation.output === undefined
                ? result
                : yield* Schema.encodeUnknownEffect(Schema.toCodecJson(operation.output))(result);
            }),
            signal,
          );
          if (!TURN_STARTS.has(method)) return answer;
          // A turn that did not start fails with the text upstream shows for it (`makeProviderFailure`).
          return answer.catch((error: unknown) => {
            if (refusal === undefined || !(error instanceof RpcError)) throw error;
            const data = typeof error.data === "object" && error.data !== null ? error.data : {};
            throw new RpcError(error.code, error.message, {
              ...data,
              providerFailure: makeProviderFailure({ cause: refusal.cause, class: "provider_error" }),
            });
          });
        }
      }
    },
  });

  /** Sends each continuation an adapter offers to Rust, which decides when it runs. */
  const drainContinuations = () =>
    Effect.gen(function* () {
      const requests = yield* ProviderContinuationRequests.ProviderContinuationRequests;
      while (true) {
        const request = yield* requests.take;
        const offerId = String(nextOffer++);
        offers.set(offerId, request);
        const {
          dispatchIfCurrent: _dispatch,
          clearIfCurrent: _clear,
          onRunEndedWithoutStarting: _ended,
          ...data
        } = request;
        peer.notify("continuation.offer", {
          offerId,
          request: data,
          guarded: request.dispatchIfCurrent !== undefined,
          watchesStart: request.onRunEndedWithoutStarting !== undefined,
        });
      }
    });

  process.stdin.on("end", () => undefined);
  await peer.done;
  // Input closed: tern-server is gone or shutting down.
  if (runtime !== undefined) await runtime.dispose().catch(() => undefined);
  process.exit(0);
};

main().catch((error) => {
  log(`bridge failed: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
  process.exit(1);
});

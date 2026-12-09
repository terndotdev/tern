// Upstream's MCP tool server (`mcp/McpHttpServer.ts`): its transport on
// `McpServer.layerHttp` and the toolkits own mode serves, registered with
// upstream's own `toolkitRegistration`, so argument decoding, results,
// approvals and the results adapters recover from `McpProviderSessions` are
// upstream's.
//
// Rust owns `/mcp`: it checks the credential (a thread's token from its own
// registry, or an MCP client session) and passes the request on to this
// server on a loopback port, with the credential's scope in a header and a
// secret only Rust knows. What the handlers read and write goes to Rust:
// thread shells (`threads.shell`) and commands (`threads.dispatch`), and for
// the thread tools what `threads.ts` asks.
// docs/server-orchestration.md ("Agent tools in own mode") lists the
// toolkits served and the ones left out.

import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  type EnvironmentId,
  OrchestrationV2ThreadShell,
  ProjectId,
  ProviderInstanceId,
  ProviderInteractionMode,
  RuntimeMode,
  ThreadId,
} from "@t3tools/contracts";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import {
  EMPTY_MCP_PROVIDER_SESSION_TOOLS,
  MCP_TOOL_EXPOSURE_HEADER,
  parseMcpToolExposureMode,
} from "@t3tools/provider-core/server/mcpSession";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as Cache from "effect/Cache";
import * as Duration from "effect/Duration";
import * as Effect from "effect/Effect";
import * as Fiber from "effect/Fiber";
import * as Layer from "effect/Layer";
import * as ManagedRuntime from "effect/ManagedRuntime";
import * as Option from "effect/Option";
import * as Predicate from "effect/Predicate";
import * as Schema from "effect/Schema";
import type * as Types from "effect/Types";
import { McpProtocol, McpServer, Toolkit } from "effect/ai";
import { HttpRouter, HttpServerRequest, HttpServerResponse } from "effect/http";
import * as ChildProcessSpawner from "effect/process/ChildProcessSpawner";

import packageJson from "#upstream/apps/server/package.json" with { type: "json" };
import { MCP_HTTP_PATH } from "#upstream/apps/server/src/httpCors.ts";
import * as McpHttpServer from "#upstream/apps/server/src/mcp/McpHttpServer.ts";
import * as McpInvocationContext from "#upstream/apps/server/src/mcp/McpInvocationContext.ts";
import {
  environmentReferenceNames,
  expandEnvironmentReferences,
} from "#upstream/apps/server/src/mcp/mcpEnvironmentReferences.ts";
import { agentTools, resolveAgentTools } from "#upstream/apps/server/src/mcp/resolveAgentTools.ts";
import * as OrchestratorMcpService from "#upstream/apps/server/src/mcp/OrchestratorMcpService.ts";
import * as OrchestratorHandlers from "#upstream/apps/server/src/mcp/toolkits/orchestrator/handlers.ts";
import { OrchestratorToolkit } from "#upstream/apps/server/src/mcp/toolkits/orchestrator/tools.ts";
import * as ProjectHandlers from "#upstream/apps/server/src/mcp/toolkits/project/handlers.ts";
import { ProjectToolkit } from "#upstream/apps/server/src/mcp/toolkits/project/tools.ts";
import * as PullRequestsHandlers from "#upstream/apps/server/src/mcp/toolkits/pullRequests/handlers.ts";
import { PullRequestsToolkit } from "#upstream/apps/server/src/mcp/toolkits/pullRequests/tools.ts";
import * as ThreadHandlers from "#upstream/apps/server/src/mcp/toolkits/thread/handlers.ts";
import { ThreadToolkit } from "#upstream/apps/server/src/mcp/toolkits/thread/tools.ts";
import * as Orchestrator from "#upstream/apps/server/src/orchestration-v2/Orchestrator.ts";
import * as ProviderAdapterRegistry from "#upstream/apps/server/src/orchestration-v2/ProviderAdapterRegistry.ts";
import * as ThreadLaunchService from "#upstream/apps/server/src/orchestration-v2/ThreadLaunchService.ts";
import * as ThreadManagementService from "#upstream/apps/server/src/orchestration-v2/ThreadManagementService.ts";
import * as RemoteDelegation from "#upstream/apps/server/src/peer/RemoteDelegation.ts";
import * as ManagedProjectFolders from "#upstream/apps/server/src/project/ManagedProjectFolders.ts";
import * as DocumentText from "#upstream/apps/server/src/provider/DocumentText.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as ScheduledTaskService from "#upstream/apps/server/src/scheduledTasks/ScheduledTaskService.ts";
import * as SecretRequests from "#upstream/apps/server/src/secrets/SecretRequests.ts";
import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import * as GitVcsDriver from "#upstream/apps/server/src/vcs/GitVcsDriver.ts";
import { readLoginShellVariables } from "#upstream/apps/server/src/os-jank.ts";
import * as ProjectService from "#upstream/apps/server/src/project/ProjectService.ts";
import * as DeviceService from "#upstream/apps/server/src/device/DeviceService.ts";
import * as GitManager from "#upstream/apps/server/src/git/GitManager.ts";
import * as PullRequestReviewGuideService from "#upstream/apps/server/src/pullRequest/PullRequestReviewGuideService.ts";
import * as PullRequestService from "#upstream/apps/server/src/pullRequest/PullRequestService.ts";
import * as PullRequestWatchService from "#upstream/apps/server/src/pullRequest/PullRequestWatchService.ts";
import { requestUrl } from "#upstream/apps/server/src/requestUrl.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";

import type { AskServer } from "./host.ts";
import { deviceToolkitService } from "./mcpDevices.ts";
import { makeLoopbackServer } from "./loopback.ts";
import { ErrorCode, RpcError } from "./protocol.ts";
import { threadLaunch, threadManagement } from "./threads.ts";

/** Where Rust puts the credential's scope, and the secret that proves Rust sent it. */
const SCOPE_HEADER = "x-tern-mcp-scope";
const SECRET_HEADER = "x-tern-mcp-secret";

/**
 * The pull request tools own mode serves: the links of a thread and its watches, which Rust
 * decides and commits. Rust's reactors read the watched pull requests and wake the thread
 * (`threads::pull_request_watch`).
 */
const SERVED_PULL_REQUEST_TOOLS = [
  "link_pull_request",
  "link_pull_requests",
  "unlink_pull_request",
  "unlink_pull_requests",
  "list_thread_pull_requests",
  "watch_pull_request",
  "unwatch_pull_request",
] as const;

const ServedPullRequestsToolkit = Toolkit.make(
  ...SERVED_PULL_REQUEST_TOOLS.map((name) => PullRequestsToolkit.tools[name]),
) as unknown as typeof PullRequestsToolkit;

/**
 * The thread tools own mode serves, from three of upstream's toolkits: reads, sends and waits
 * (the orchestrator's), organizing a thread (the threads toolkit's) and launching one (the
 * projects toolkit's). Rust answers what they read and write (`threads.ts`).
 */
const SERVED_ORCHESTRATOR_TOOLS = [
  "t3_thread_list",
  "t3_thread_read",
  "t3_thread_send",
  "t3_thread_wait",
] as const;

const ServedOrchestratorToolkit = Toolkit.make(
  ...SERVED_ORCHESTRATOR_TOOLS.map((name) => OrchestratorToolkit.tools[name]),
) as unknown as typeof OrchestratorToolkit;

const ServedThreadToolkit = Toolkit.make(
  ThreadToolkit.tools.t3_thread_organize,
) as unknown as typeof ThreadToolkit;

const ServedProjectToolkit = Toolkit.make(
  ProjectToolkit.tools.t3_thread_launch,
) as unknown as typeof ProjectToolkit;

/** A launch into the No project's scratch folders, which own mode does not lay out. */
const scratchRefused = Effect.fail({
  message:
    "A thread without a project cannot be launched here yet. Pass the projectId of a project.",
});

// `mcpProtocols` in `McpHttpServer.ts`: the first is the fallback for an unknown version.
const mcpProtocols = [McpProtocol.v2025_06_18, McpProtocol.v2026_07_28] as const;

/** The scope Rust resolved for the credential, as it sends it. */
const RustScope = Schema.Struct({
  environmentId: Schema.String,
  requestNamespace: Schema.String,
  thread: Schema.optional(
    Schema.Struct({
      threadId: ThreadId,
      providerSessionId: Schema.String,
      providerInstanceId: ProviderInstanceId,
      subagent: Schema.Boolean,
    }),
  ),
  client: Schema.optional(
    Schema.Struct({
      sessionId: Schema.String,
      label: Schema.String,
      access: Schema.Union([Schema.Literal("read-only"), RuntimeMode]),
    }),
  ),
  capabilities: Schema.Array(Schema.String),
  issuedAt: Schema.Number,
});
const decodeScope = Schema.decodeUnknownOption(Schema.fromJsonString(RustScope));

const decodeModeLimit = Schema.decodeUnknownOption(
  Schema.Struct({ runtimeMode: RuntimeMode, interactionMode: ProviderInteractionMode }),
);

/** `withModeLimit` in `McpHttpServer.ts`: undefined when the header is malformed. */
const withModeLimit = (
  invocation: McpInvocationContext.McpInvocationScope,
  request: HttpServerRequest.HttpServerRequest,
): McpInvocationContext.McpInvocationScope | undefined => {
  const header = request.headers[McpInvocationContext.MODE_LIMIT_HEADER];
  if (header === undefined || invocation.client === undefined) return invocation;
  const [runtimeMode, interactionMode, ...rest] = header.trim().split("/");
  const limit = rest.length === 0 ? decodeModeLimit({ runtimeMode, interactionMode }) : Option.none();
  return Option.isNone(limit)
    ? undefined
    : { ...invocation, client: { ...invocation.client, narrowedTo: limit.value } };
};

const invalidModeLimit = HttpServerResponse.jsonUnsafe(
  {
    error: "invalid_mode_limit",
    message: "T3-Mode-Limit must be <runtimeMode>/<interactionMode>, e.g. auto/default.",
  },
  { status: 400, headers: { "cache-control": "no-store" } },
);

/** `isUndefinedNotification` in `McpHttpServer.ts`, for the Go MCP SDK's notifications. */
const isUndefinedNotification = Effect.fnUntraced(function* (
  request: HttpServerRequest.HttpServerRequest,
) {
  const method = request.headers["mcp-method"];
  const protocol = mcpProtocols.find(
    (candidate) => candidate.protocolVersion === request.headers["mcp-protocol-version"],
  );
  if (
    request.method !== "POST" ||
    protocol?.runtime._tag !== "Stateless" ||
    !method?.startsWith("notifications/") ||
    protocol.clientRpcs.requests.has(method)
  ) {
    return false;
  }
  const message = yield* Effect.orElseSucceed(request.json, () => undefined);
  return (
    Predicate.isReadonlyObject(message) &&
    message.jsonrpc === "2.0" &&
    message.method === method &&
    !Predicate.hasProperty(message, "id")
  );
});

/** `normalizeMcpHttpResponse`: an empty 200 is a 202. */
const normalizeMcpHttpResponse = (response: HttpServerResponse.HttpServerResponse) => {
  const bodyIsEmpty =
    response.body._tag === "Empty" ||
    (response.body._tag === "Uint8Array" && response.body.contentLength === 0) ||
    (response.body._tag === "Raw" && response.body.contentLength === 0);
  return response.status === 200 && bodyIsEmpty
    ? HttpServerResponse.setStatus(response, 202)
    : response;
};

// Unanswered by then, the request goes on with forge tools listed, as upstream's does.
const FORGE_LOOKUP_WAIT = Duration.seconds(1);

/** `AuthenticatedHttpEffect` and `McpAuthMiddleware` in `McpHttpServer.ts`. */
type AuthenticatedHttpEffect = Effect.Effect<
  HttpServerResponse.HttpServerResponse,
  Types.unhandled,
  McpInvocationContext.McpInvocationContext
>;
type McpAuthMiddleware = (
  httpEffect: AuthenticatedHttpEffect,
) => Effect.Effect<
  HttpServerResponse.HttpServerResponse,
  Types.unhandled,
  HttpServerRequest.HttpServerRequest
>;

/**
 * `makeMcpAuthMiddleware` past the credential, which Rust checked: the per-request flags
 * upstream adds to the scope. Own mode has no linked environments, so a client is never linked
 * and sends no sender thread.
 */
const makeMiddleware = (secret: string) =>
  Effect.gen(function* () {
    const serverSettings = yield* ServerSettings.ServerSettingsService;
    const runtimeModeCeiling = serverSettings.managedPolicy?.limits?.maxRuntimeMode;
    const settingsFlags = serverSettings.getSettings.pipe(
      Effect.map((settings) => ({
        linkedEnvironments: settings.linkedEnvironmentsEnabled,
        agentFeedback: settings.agentFeedback.mode,
        workflows: settings.workflowsEnabled,
      })),
      Effect.orElseSucceed(() => ({
        linkedEnvironments: false,
        agentFeedback: "off" as const,
        workflows: false,
      })),
    );
    const pullRequests = yield* PullRequestService.PullRequestService;
    const threads = yield* ThreadManagementService.ThreadManagementService;
    const lookupScope = yield* Effect.scope;
    const forgeOfThread = yield* Cache.make({
      capacity: 1_000,
      timeToLive: Duration.minutes(1),
      lookup: (threadId: ThreadId): Effect.Effect<boolean | undefined> =>
        threads.getThreadShell(threadId).pipe(
          Effect.flatMap((thread) =>
            thread === null ? Effect.undefined : pullRequests.servesProject(thread.projectId),
          ),
          Effect.orElseSucceed(() => undefined),
        ),
    });
    const refused = HttpServerResponse.empty({ status: 403 });
    return Effect.fnUntraced(function* (
      httpEffect: AuthenticatedHttpEffect,
    ) {
      const request = yield* HttpServerRequest.HttpServerRequest;
      if (request.headers[SECRET_HEADER] !== secret) return refused;
      const sent = decodeScope(
        Buffer.from(request.headers[SCOPE_HEADER] ?? "", "base64url").toString("utf8"),
      );
      if (Option.isNone(sent)) return refused;
      const { thread, client, capabilities, ...rest } = sent.value;
      const invocation: McpInvocationContext.McpInvocationScope = {
        ...rest,
        environmentId: rest.environmentId as EnvironmentId,
        thread,
        client: client === undefined ? undefined : { ...client, linked: false },
        capabilities: new Set(capabilities as ReadonlyArray<McpInvocationContext.McpCapability>),
      };
      const asked = withModeLimit(invocation, request);
      if (asked === undefined) return invalidModeLimit;
      const limited = McpInvocationContext.withRuntimeModeCeiling(asked, runtimeModeCeiling);
      const { linkedEnvironments, agentFeedback, workflows } = yield* settingsFlags;
      const origin = Option.getOrUndefined(Option.map(requestUrl(request), (url) => url.origin));
      const forge =
        limited.thread === undefined
          ? undefined
          : yield* Cache.get(forgeOfThread, limited.thread.threadId).pipe(
              Effect.forkIn(lookupScope),
              Effect.flatMap(Fiber.join),
              Effect.timeoutOption(FORGE_LOOKUP_WAIT),
              Effect.map(Option.getOrUndefined),
            );
      const toolExposure = parseMcpToolExposureMode(request.headers[MCP_TOOL_EXPOSURE_HEADER]);
      const admitted: McpInvocationContext.McpInvocationScope = {
        ...limited,
        linkedEnvironments,
        agentFeedback,
        workflows,
        origin,
        ...(forge === undefined ? {} : { forge }),
        ...(toolExposure === undefined ? {} : { toolExposure }),
      };
      if (yield* isUndefinedNotification(request)) return HttpServerResponse.empty({ status: 202 });
      return yield* httpEffect.pipe(
        Effect.provideService(McpInvocationContext.McpInvocationContext, admitted),
        Effect.map(normalizeMcpHttpResponse),
      );
    }) satisfies McpAuthMiddleware;
  });

const decodeShell = Schema.decodeUnknownEffect(
  Schema.toCodecJson(Schema.NullOr(OrchestrationV2ThreadShell)),
);

/**
 * A thread's shell as `ThreadManagementService.getThreadShell` reads it: `null` for a thread
 * that is missing, a deleted one with its `deletedAt`.
 */
const threadShellOf = (ask: AskServer) => (threadId: ThreadId) =>
  Effect.tryPromise({
    try: () => ask("threads.shell", { threadId }),
    catch: (cause) => cause,
  }).pipe(
    Effect.flatMap((shell) => decodeShell(shell)),
    Effect.mapError((cause) => new Orchestrator.OrchestratorProjectionError({ threadId, cause })),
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

/** A service of another runtime, shared rather than built again. */
const fromRuntime = (
  runtime: () => ManagedRuntime.ManagedRuntime<any, any>,
  tag: any,
): Layer.Layer<any> => Layer.effect(tag, Effect.promise(() => runtime().runPromise(tag as never)));

/** The services the served toolkits read, from the runtimes that hold them and from Rust. */
const servicesLayer = (
  ask: AskServer,
  main: () => ManagedRuntime.ManagedRuntime<any, any>,
  sourceControl: () => ManagedRuntime.ManagedRuntime<any, any>,
) => {
  const getThreadShell = threadShellOf(ask);
  const dispatch = (command: unknown) =>
    Effect.tryPromise({
      try: () => ask("threads.dispatch", { command }),
      catch: (cause) =>
        new Orchestrator.OrchestratorDispatchError({
          commandId: (command as { commandId?: string }).commandId,
          commandType: String((command as { type?: string }).type),
          // Rust's refusal, as the decider's message reads.
          cause: cause instanceof Error ? cause.message : String(cause),
        } as never),
    });
  const threads = partial(
    ThreadManagementService.ThreadManagementService,
    threadManagement(ask, getThreadShell),
  );
  const launches = partial(ThreadLaunchService.ThreadLaunchService, threadLaunch(ask));
  const providers = fromRuntime(main, ProviderRegistry.ProviderRegistry);
  const git = fromRuntime(sourceControl, GitVcsDriver.GitVcsDriver);
  const projects = fromRuntime(sourceControl, ProjectService.ProjectService);
  const settings = fromRuntime(sourceControl, ServerSettings.ServerSettingsService);
  // Upstream's service for the orchestrator's tools, on the services above. Delegation,
  // scheduled tasks, secrets and linked environments, which its served tools never reach, are
  // left out.
  const orchestratorMcp = OrchestratorMcpService.layer.pipe(
    Layer.provide(
      Layer.mergeAll(
        threads,
        launches,
        providers,
        git,
        projects,
        settings,
        partial(ProviderAdapterRegistry.ProviderAdapterRegistryV2, {}),
        partial(ScheduledTaskService.ScheduledTaskService, {}),
        partial(SecretRequests.SecretRequests, {}),
        partial(RemoteDelegation.RemoteDelegation, {}),
        NodeCrypto.layer,
      ),
    ),
  );
  return Layer.mergeAll(
    threads,
    launches,
    orchestratorMcp,
    partial(Orchestrator.OrchestratorV2, { getThreadShell, dispatch }),
    partial(ManagedProjectFolders.ManagedProjectFolders, { ensureScratchProject: scratchRefused }),
    // Reads uploaded documents, which a launch here never carries (uploads are not served).
    partial(DocumentText.DocumentText, {}),
    partial(RemoteDelegation.RemoteDelegation, {}),
    providers,
    git,
    fromRuntime(sourceControl, ServerConfig.ServerConfig),
    // Upstream's watch registration: the start read here, the watch decided and kept in Rust.
    PullRequestWatchService.layer.pipe(
      Layer.provide(
        Layer.mergeAll(
          partial(Orchestrator.OrchestratorV2, { getThreadShell, dispatch }),
          fromRuntime(sourceControl, PullRequestService.PullRequestService),
          NodeCrypto.layer,
        ),
      ),
    ),
    // Review guides are not served (their tools are not registered).
    partial(PullRequestReviewGuideService.PullRequestReviewGuideService, {}),
    fromRuntime(sourceControl, PullRequestService.PullRequestService),
    fromRuntime(sourceControl, GitManager.GitManager),
    projects,
    settings,
    fromRuntime(main, McpProviderSessions.McpProviderSessions),
    partial(DeviceService.DeviceService, deviceToolkitService(ask)),
    NodeServices.layer,
    NodeCrypto.layer,
  );
};

/** The toolkits own mode serves, on upstream's transport. */
const transportLayer = (secret: string) =>
  McpServer.layerHttp({
    name: "T3 Code",
    version: packageJson.version,
    path: MCP_HTTP_PATH,
    protocols: mcpProtocols,
    allowSessionTermination: true,
    registrations: Layer.mergeAll(
      McpHttpServer.toolkitRegistration(ServedPullRequestsToolkit, PullRequestsHandlers.layer as never),
      McpHttpServer.toolkitRegistration(ServedOrchestratorToolkit, OrchestratorHandlers.layer as never),
      McpHttpServer.toolkitRegistration(ServedThreadToolkit, ThreadHandlers.layer as never),
      McpHttpServer.toolkitRegistration(ServedProjectToolkit, ProjectHandlers.layer as never),
      McpHttpServer.layerToolSearch,
      // Shown to a credential with the `device` capability only (`EnabledWhen`).
      McpHttpServer.layerDeviceToolkit,
    ),
  }).pipe(
    Layer.provide(
      HttpRouter.middleware<{ provides: McpInvocationContext.McpInvocationContext }>()(
        makeMiddleware(secret),
      ).layer,
    ),
  );

/**
 * The MCP server, started on a loopback port the first time Rust asks for it
 * (`mcp.address`), and stopped with the bridge.
 */
export const makeMcpServer = (
  ask: AskServer,
  main: () => ManagedRuntime.ManagedRuntime<any, any>,
  sourceControl: () => ManagedRuntime.ManagedRuntime<any, any>,
) =>
  makeLoopbackServer("MCP", (secret) =>
    HttpRouter.serve(transportLayer(secret), { disableLogger: true }).pipe(
      Layer.provide(servicesLayer(ask, main, sourceControl)),
    ),
  );

/** What Rust sends to prepare a thread's MCP session (`mcpSessions.prepare`). */
const PrepareInput = Schema.Struct({
  environmentId: Schema.String,
  threadId: ThreadId,
  projectId: Schema.NullOr(ProjectId),
  providerSessionId: Schema.String,
  providerInstanceId: ProviderInstanceId,
  endpoint: Schema.String,
  authorizationHeader: Schema.String,
  capabilities: Schema.Array(Schema.String),
  toolOverrides: Schema.optional(Schema.Unknown),
});
const decodePrepare = Schema.decodeUnknownEffect(Schema.toCodecJson(PrepareInput));

/**
 * `prepareMcpSession` in `ProviderSessionManager.ts` past the credential, which Rust issued:
 * the user's tools for the thread (`resolveAgentTools`, with environment references read from
 * the environment or the login shell), set where the adapters read them.
 */
export const prepareSession = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const input = yield* decodePrepare(fields).pipe(
      Effect.mapError((error) => new RpcError(ErrorCode.invalidParams, `mcpSessions.prepare: ${String(error)}`)),
    );
    const sessions = yield* McpProviderSessions.McpProviderSessions;
    const settings = yield* (yield* ServerSettings.ServerSettingsService).getSettings;
    const resolved = yield* Effect.try(() =>
      resolveAgentTools(settings, input.projectId, input.toolOverrides as never),
    ).pipe(Effect.orElseSucceed(() => EMPTY_MCP_PROVIDER_SESSION_TOOLS));
    const tools = yield* withEnvironmentReferences(input.threadId, resolved);
    const capabilities = new Set(input.capabilities);
    yield* sessions.set({
      environmentId: input.environmentId as EnvironmentId,
      threadId: input.threadId,
      providerSessionId: input.providerSessionId,
      providerInstanceId: input.providerInstanceId,
      endpoint: input.endpoint,
      authorizationHeader: input.authorizationHeader,
      browserToolsAvailable: capabilities.has("preview"),
      capabilities,
      tools,
    });
    return null;
  });

const withEnvironmentReferences = Effect.fn("tern.withEnvironmentReferences")(function* (
  threadId: ThreadId,
  tools: typeof EMPTY_MCP_PROVIDER_SESSION_TOOLS,
) {
  const names = environmentReferenceNames(tools.servers);
  if (names.length === 0) return tools;
  const environment = yield* HostProcess.Environment;
  const spawner = yield* Effect.serviceOption(ChildProcessSpawner.ChildProcessSpawner);
  // Read each time, so a token rotated in the shell profile reaches the next session.
  const unset = names.filter((name) => environment[name] === undefined);
  const shell: Partial<Record<string, string>> =
    unset.length === 0 || Option.isNone(spawner)
      ? {}
      : yield* readLoginShellVariables(unset).pipe(
          Effect.provideService(ChildProcessSpawner.ChildProcessSpawner, spawner.value),
        );
  const expanded = expandEnvironmentReferences(tools.servers, (name) => environment[name] ?? shell[name]);
  if (expanded.missing.length > 0) {
    yield* Effect.logWarning("Left out MCP servers whose environment variables aren't set.", {
      threadId,
      missing: expanded.missing,
    });
  }
  return agentTools(expanded.servers, tools.disabledSkills);
});

/** `clearMcpSession`: the thread's session config, when it is still the one `providerSessionId` names. */
export const clearSession = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const sessions = yield* McpProviderSessions.McpProviderSessions;
    const threadId = ThreadId.make(String(fields.threadId));
    const providerSessionId = fields.providerSessionId;
    if (
      typeof providerSessionId !== "string" ||
      (yield* sessions.read(threadId))?.providerSessionId === providerSessionId
    ) {
      yield* sessions.clear(threadId);
    }
    return null;
  });

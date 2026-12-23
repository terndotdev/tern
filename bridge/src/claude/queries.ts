// The SDK queries this program runs for tern-server: one `query()` each, with its prompt queue,
// its controls and the callbacks it forwards.
import type {
  HookCallbackMatcher,
  HookEvent,
  Options,
  Query,
  SDKUserMessage,
} from "@anthropic-ai/claude-agent-sdk";

import { ErrorCode, RpcError, type Peer } from "../protocol.ts";
import { signalProcessGroup, spawnClaudeProcessGroup, WINDOWS } from "./process.ts";
import { Ask, Notify } from "./protocol.ts";
import type { Sdk } from "./sdk.ts";

// Only a CLI that fails before its first message explains itself on stderr; tern-server reads
// this much of it.
const STDERR_TAIL_LENGTH = 2_048;
// Node can report the exit before it has read what the CLI wrote to stderr.
const STDERR_DRAIN_MS = 1_000;
// How long a killed CLI may take to exit.
const KILL_WAIT_MS = 10_000;
/** How long CLIs that were told to stop get to exit before this program does, as long as a group's
 * watcher (`process.ts`) gives them. */
const EXIT_WAIT_MS = 5_000;

/** Resolves after `ms`, without keeping this program alive. */
function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms).unref());
}

/** A prompt the query reads, fed by `query.input`. */
class PromptQueue implements AsyncIterable<SDKUserMessage> {
  private readonly queued: SDKUserMessage[] = [];
  private waiting: ((result: IteratorResult<SDKUserMessage>) => void) | undefined;
  private closed = false;

  push(message: SDKUserMessage): void {
    if (this.closed) throw new RpcError(ErrorCode.failed, "the query's input is closed");
    const waiting = this.waiting;
    if (waiting !== undefined) {
      this.waiting = undefined;
      waiting({ value: message, done: false });
    } else {
      this.queued.push(message);
    }
  }

  close(): void {
    this.closed = true;
    this.queued.length = 0;
    const waiting = this.waiting;
    this.waiting = undefined;
    waiting?.({ value: undefined, done: true });
  }

  [Symbol.asyncIterator](): AsyncIterator<SDKUserMessage> {
    return {
      next: () => {
        const message = this.queued.shift();
        if (message !== undefined) return Promise.resolve({ value: message, done: false });
        if (this.closed) return Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve) => (this.waiting = resolve));
      },
      return: () => {
        this.close();
        return Promise.resolve({ value: undefined, done: true });
      },
    };
  }
}

interface Running {
  readonly query: Query;
  readonly prompt: PromptQueue;
  readonly abort: AbortController;
  pid: number | undefined;
  exited: Promise<void>;
  processExited: boolean;
}

/** What tern-server sends in `query.start`. */
export interface StartParams {
  readonly queryId: string;
  /** The SDK's options, every one built by tern-server; no function among them. */
  readonly options: Record<string, unknown>;
  /** Which of the SDK's callbacks to install; each becomes a request to tern-server. */
  readonly callbacks?: {
    readonly canUseTool?: boolean;
    readonly onElicitation?: boolean;
    readonly onUserDialog?: boolean;
  };
  /** The hooks to install, by event, each matcher without its callbacks. */
  readonly hooks?: Partial<Record<HookEvent, ReadonlyArray<Omit<HookCallbackMatcher, "hooks">>>>;
}

const CAN_USE_TOOL_SHADOWED_WARNING = "CLAUDE_SDK_CAN_USE_TOOL_SHADOWED";

// query() warns when canUseTool meets bypassPermissions or bare allowedTools. tern installs
// canUseTool in every mode on purpose (questions, ask rules), so the warning is noise.
function withoutCanUseToolShadowedWarning<A>(run: () => A): A {
  const emitWarning = process.emitWarning;
  process.emitWarning = function (this: NodeJS.Process, ...args: Parameters<typeof emitWarning>) {
    const [, options] = args;
    if (typeof options === "object" && options.code === CAN_USE_TOOL_SHADOWED_WARNING) return;
    return Reflect.apply(emitWarning, this, args);
  } as typeof emitWarning;
  try {
    return run();
  } finally {
    process.emitWarning = emitWarning;
  }
}

function errorReport(cause: unknown): Record<string, unknown> {
  const report: Record<string, unknown> = {
    message: cause instanceof Error ? cause.message : String(cause),
  };
  if (typeof cause === "object" && cause !== null) {
    // The SDK's exit error appends stderr to `message`; `telemetryMessage` leaves it out.
    const { errorClass, telemetryMessage } = cause as Record<string, unknown>;
    if (typeof errorClass === "string") report.errorClass = errorClass;
    if (typeof telemetryMessage === "string") report.telemetryMessage = telemetryMessage;
  }
  return report;
}

function stringField(input: unknown, name: string): string {
  const value = typeof input === "object" && input !== null ? Reflect.get(input, name) : undefined;
  if (typeof value !== "string") {
    throw new RpcError(ErrorCode.invalidParams, `${name} must be a string`);
  }
  return value;
}

export class Queries {
  private readonly running = new Map<string, Running>();
  private readonly peer: Peer;

  constructor(peer: Peer) {
    this.peer = peer;
  }

  /** Starts query `params.queryId` with `sdk`, which the caller loaded. */
  start(params: StartParams, { query }: Sdk): void {
    const { queryId } = params;
    if (this.running.has(queryId)) {
      throw new RpcError(ErrorCode.invalidParams, `query ${queryId} is already running`);
    }
    const peer = this.peer;
    const prompt = new PromptQueue();
    const abort = new AbortController();
    let stderrTail = "";
    let answered = false;
    let stderrClosed: Promise<void> = Promise.resolve();
    let processExited = false;
    let exited: Promise<void> = Promise.resolve();
    let pid: number | undefined;

    const hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>> = {};
    for (const [event, matchers] of Object.entries(params.hooks ?? {})) {
      hooks[event as HookEvent] = (matchers ?? []).map((matcher, index) => ({
        ...matcher,
        hooks: [
          (input, toolUseId, { signal }) =>
            peer.request(
              Ask.hook,
              { queryId, event, matcher: index, input, toolUseId: toolUseId ?? null },
              signal,
            ) as never,
        ],
      }));
    }

    const options: Options = {
      ...(params.options as Options),
      abortController: abort,
      ...(Object.keys(hooks).length === 0 ? {} : { hooks }),
      ...(params.callbacks?.canUseTool
        ? {
            canUseTool: (toolName, input, { signal, ...rest }) =>
              peer.request(Ask.canUseTool, { queryId, toolName, input, options: rest }, signal) as never,
          }
        : {}),
      ...(params.callbacks?.onElicitation
        ? {
            onElicitation: (request, { signal, requestId }) =>
              peer.request(Ask.elicitation, { queryId, request, requestId }, signal) as never,
          }
        : {}),
      ...(params.callbacks?.onUserDialog
        ? {
            onUserDialog: (request, { signal, requestId }) =>
              peer.request(Ask.userDialog, { queryId, request, requestId }, signal) as never,
          }
        : {}),
      spawnClaudeCodeProcess: (spawnOptions) => {
        let stderrDone = () => {};
        stderrClosed = new Promise((resolve) => (stderrDone = resolve));
        let exitDone = () => {};
        exited = new Promise((resolve) => (exitDone = resolve));
        const child = spawnClaudeProcessGroup(spawnOptions, {
          record: async (childPid) => {
            await peer.request(Ask.spawned, { queryId, pid: childPid });
          },
          onStderr: (text) => {
            if (!answered) stderrTail = (stderrTail + text).slice(-STDERR_TAIL_LENGTH);
          },
          onStderrClose: stderrDone,
          onExit: () => {
            processExited = true;
            const entry = this.running.get(queryId);
            if (entry !== undefined) entry.processExited = true;
            exitDone();
          },
        });
        // A spawn that fails emits only "error".
        child.once("error", () => {
          processExited = true;
          exitDone();
        });
        pid = child.pid;
        const entry = this.running.get(queryId);
        if (entry !== undefined) {
          entry.pid = pid;
          entry.exited = exited;
        }
        return child;
      },
    };

    const runtime = withoutCanUseToolShadowedWarning(() => query({ prompt, options }));
    this.running.set(queryId, {
      query: runtime,
      prompt,
      abort,
      pid,
      exited,
      processExited,
    });

    void (async () => {
      let error: Record<string, unknown> | undefined;
      try {
        for await (const message of runtime) {
          answered = true;
          peer.notify(Notify.message, { queryId, message });
        }
      } catch (cause) {
        if (!answered) {
          await Promise.race([stderrClosed, delay(STDERR_DRAIN_MS)]);
        }
        error = errorReport(cause);
      } finally {
        prompt.close();
        this.running.delete(queryId);
      }
      peer.notify(Notify.ended, {
        queryId,
        ...(error === undefined ? {} : { error }),
        ...(answered ? {} : { stderr: stderrTail }),
      });
    })();
  }

  input(queryId: string, message: SDKUserMessage): void {
    this.get(queryId).prompt.push(message);
  }

  async control(queryId: string, operation: string, input: unknown): Promise<unknown> {
    const { query: runtime } = this.get(queryId);
    switch (operation) {
      case "initializationResult":
        return await runtime.initializationResult();
      case "interrupt":
        return (await runtime.interrupt()) ?? null;
      case "setModel":
        return await runtime.setModel(stringField(input, "model"));
      case "setPermissionMode":
        return await runtime.setPermissionMode(stringField(input, "mode") as never);
      case "applyFlagSettings":
        return await runtime.applyFlagSettings(Reflect.get(input as object, "settings") as never);
      case "stopTask":
        return await runtime.stopTask(stringField(input, "taskId"));
      case "backgroundTasks":
        return await runtime.backgroundTasks(stringField(input, "toolUseId"));
      case "mcpServerStatus":
        return await runtime.mcpServerStatus();
      case "readMcpResource":
        return await runtime.readMcpResource(stringField(input, "server"), stringField(input, "uri"));
      case "reconnectMcpServer":
        return await runtime.reconnectMcpServer(stringField(input, "server"));
      case "setMcpServers":
        // MCP credentials reach the CLI on its stdin, not in its arguments or environment.
        return await runtime.setMcpServers(Reflect.get(input as object, "servers") as never);
      case "usage":
        return await runtime.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({
          skipBehaviors: true,
        });
      case "getSettings": {
        const getSettings: unknown = Reflect.get(runtime, "getSettings");
        if (typeof getSettings !== "function") return null;
        return await Reflect.apply(getSettings, runtime, []);
      }
      case "request": {
        // A control request the SDK has no method for (`mcp_call`, `list_permission_rules`,
        // `rename_session`, `mcp_authenticate`, `mcp_oauth_callback_url`), sent as its own
        // `readMcpResource` sends one. The answer is the reply's `response`.
        const send: unknown = Reflect.get(runtime, "request");
        if (typeof send !== "function") {
          throw new RpcError(ErrorCode.failed, "This Claude Agent SDK cannot send control requests.");
        }
        stringField(input, "subtype");
        const reply: unknown = await Reflect.apply(send, runtime, [input]);
        return typeof reply === "object" && reply !== null ? (Reflect.get(reply, "response") ?? null) : null;
      }
      default:
        throw new RpcError(ErrorCode.invalidParams, `unknown query control ${operation}`);
    }
  }

  /** Ends a query. `kill` stops its CLI's process group first and waits for it to exit, for a
   * query that failed to start, so the old CLI cannot take a retried prompt. */
  async close(queryId: string, kill: boolean): Promise<void> {
    const entry = this.running.get(queryId);
    if (entry === undefined) return;
    entry.prompt.close();
    if (kill) {
      if (!entry.processExited && entry.pid !== undefined) {
        signalProcessGroup(entry.pid, "SIGKILL");
      }
      await Promise.race([entry.exited, delay(KILL_WAIT_MS)]);
      // Node gained `Symbol.asyncDispose` in 18.18 and 20.5; the SDK defines it when missing.
      await entry.query[Symbol.asyncDispose]();
      return;
    }
    entry.query.close();
  }

  /** Ends every query, as this program stops. */
  async closeAll(): Promise<void> {
    const running = [...this.running.entries()];
    await Promise.all(running.map(([queryId]) => this.close(queryId, false)));
    // Their CLIs save what they did before they exit. A process group outlives this program for
    // that; on Windows they end with it, so it waits for them.
    if (WINDOWS) {
      await Promise.race([Promise.all(running.map(([, { exited }]) => exited)), delay(EXIT_WAIT_MS)]);
    }
  }

  private get(queryId: string): Running {
    const entry = this.running.get(queryId);
    if (entry === undefined) {
      throw new RpcError(ErrorCode.failed, `query ${queryId} is not running`);
    }
    return entry;
  }
}

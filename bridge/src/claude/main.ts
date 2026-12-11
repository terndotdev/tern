// The Claude adapter's Node side: runs `@anthropic-ai/claude-agent-sdk` for tern-server over
// stdio, which `tern-server-claude` drives. Started as `bin.ts claude-adapter`.
import * as NodeFs from "node:fs/promises";
import { createRequire } from "node:module";
import * as NodePath from "node:path";
import {
  query,
  resolveSettings,
  type Options,
  type SDKUserMessage,
  type SettingSource,
} from "@anthropic-ai/claude-agent-sdk";

import { ErrorCode, Peer, RpcError } from "../protocol.ts";
import { history, type HistoryParams } from "./history.ts";
import { CLAUDE_PROTOCOL_VERSION, Method } from "./protocol.ts";
import { Queries, type StartParams } from "./queries.ts";

function object(params: unknown): Record<string, unknown> {
  if (typeof params !== "object" || params === null || Array.isArray(params)) {
    throw new RpcError(ErrorCode.invalidParams, "params must be an object");
  }
  return params as Record<string, unknown>;
}

function string(params: Record<string, unknown>, name: string): string {
  const value = params[name];
  if (typeof value !== "string" || value === "") {
    throw new RpcError(ErrorCode.invalidParams, `${name} must be a string`);
  }
  return value;
}

/** The SDK's version, from its package beside its entry. The entry is found as `require` finds
 * it, since `import.meta.resolve` needs Node 20.6. */
async function sdkVersion(): Promise<string | null> {
  try {
    const entry = createRequire(import.meta.url).resolve("@anthropic-ai/claude-agent-sdk");
    const manifest = JSON.parse(
      await NodeFs.readFile(NodePath.join(NodePath.dirname(entry), "package.json"), "utf8"),
    ) as { readonly version?: unknown };
    return typeof manifest.version === "string" ? manifest.version : null;
  } catch {
    return null;
  }
}

/** Starts Claude Code with a prompt that never comes, so no message reaches the model, and reads
 * what it reports at start: the account, models and commands, then optionally its usage limits
 * and settings. Cancelling the request stops it. */
async function probe(params: Record<string, unknown>, signal: AbortSignal): Promise<unknown> {
  const abort = new AbortController();
  const stop = () => abort.abort();
  signal.addEventListener("abort", stop, { once: true });
  const runtime = query({
    // oxlint-disable-next-line require-yield -- never yields, so no prompt reaches the model
    prompt: (async function* (): AsyncGenerator<SDKUserMessage> {
      await new Promise((resolve) => abort.signal.addEventListener("abort", resolve, { once: true }));
    })(),
    options: { ...(object(params.options) as Options), abortController: abort },
  });
  try {
    const init = await runtime.initializationResult();
    const optional = (run: () => Promise<unknown>) =>
      run().then(
        (value) => ({ ok: value ?? null }),
        (cause: unknown) => ({ error: cause instanceof Error ? cause.message : String(cause) }),
      );
    const [usage, settings] = await Promise.all([
      params.usage === true
        ? optional(() =>
            runtime.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({ skipBehaviors: true }),
          )
        : undefined,
      params.settings === true
        ? optional(async () => {
            const getSettings: unknown = Reflect.get(runtime, "getSettings");
            return typeof getSettings === "function" ? await Reflect.apply(getSettings, runtime, []) : null;
          })
        : undefined,
    ]);
    return {
      init,
      ...(usage === undefined ? {} : { usage }),
      ...(settings === undefined ? {} : { settings }),
    };
  } finally {
    signal.removeEventListener("abort", stop);
    abort.abort();
    runtime.close();
  }
}

let queries: Queries | undefined;

const peer: Peer = new Peer({
  input: process.stdin,
  output: process.stdout,
  onNotification: () => {},
  onRequest: async (method, rawParams, signal) => {
    const params = object(rawParams ?? {});
    switch (method) {
      case Method.initialize: {
        if (params.protocolVersion !== CLAUDE_PROTOCOL_VERSION) {
          throw new RpcError(
            ErrorCode.invalidParams,
            `tern-server speaks the Claude adapter's protocol ${String(params.protocolVersion)}; this one speaks ${CLAUDE_PROTOCOL_VERSION}`,
          );
        }
        return { protocolVersion: CLAUDE_PROTOCOL_VERSION, sdkVersion: await sdkVersion() };
      }
      case Method.shutdown:
        await queries?.closeAll();
        setImmediate(() => process.exit(0));
        return null;
      case Method.probe:
        return await probe(params, signal);
      case Method.settings: {
        const cwd = params.cwd;
        return await resolveSettings({
          ...(typeof cwd === "string" ? { cwd } : {}),
          settingSources: (Array.isArray(params.settingSources)
            ? params.settingSources
            : []) as SettingSource[],
        });
      }
      case Method.queryStart:
        object(params.options);
        string(params, "queryId");
        (queries ??= new Queries(peer)).start(params as unknown as StartParams);
        return null;
      case Method.queryInput:
        (queries ??= new Queries(peer)).input(
          string(params, "queryId"),
          object(params.message) as unknown as SDKUserMessage,
        );
        return null;
      case Method.queryControl:
        return (
          (await (queries ??= new Queries(peer)).control(
            string(params, "queryId"),
            string(params, "operation"),
            params.input ?? {},
          )) ?? null
        );
      case Method.queryClose:
        await (queries ??= new Queries(peer)).close(string(params, "queryId"), params.kill === true);
        return null;
      case Method.sessionMessages:
        return await history("messages", params as unknown as HistoryParams);
      case Method.sessionFork:
        return await history("fork", params as unknown as HistoryParams);
      case Method.subagentMessages:
        return await history("subagentMessages", params as unknown as HistoryParams);
      default:
        throw new RpcError(ErrorCode.methodNotFound, `unknown method ${method}`);
    }
  },
});

// tern-server closing the pipe ends every query, whose CLIs then stop with their groups.
await peer.done;
await queries?.closeAll();
process.exit(0);

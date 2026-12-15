// The Claude adapter's Node side: runs `@anthropic-ai/claude-agent-sdk` for tern-server over
// stdio, which `tern-server-claude` drives. Started as `bin.ts claude-adapter`.
import type { SDKUserMessage, SettingSource } from "@anthropic-ai/claude-agent-sdk";

import { ErrorCode, Peer, RpcError } from "../protocol.ts";
import { history, type HistoryParams } from "./history.ts";
import { probe, probesFinished } from "./probe.ts";
import { CLAUDE_PROTOCOL_VERSION, Method } from "./protocol.ts";
import { Queries, type StartParams } from "./queries.ts";
import { loadSdk, sdkInfo } from "./sdk.ts";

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

/** How long this program waits, as it stops, for the probes that must finish. */
const PROBES_WAIT_MS = 30_000;

let queries: Queries | undefined;

/** Ends every query and lets the probes that must finish do so. */
async function stopAll(): Promise<void> {
  await Promise.all([queries?.closeAll(), probesFinished(PROBES_WAIT_MS)]);
}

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
        return { protocolVersion: CLAUDE_PROTOCOL_VERSION, ...(await sdkInfo()) };
      }
      case Method.shutdown:
        await stopAll();
        setImmediate(() => process.exit(0));
        return null;
      case Method.probe:
        return await probe(
          await loadSdk(),
          {
            options: object(params.options),
            usage: params.usage === true,
            settings: params.settings === true,
            finish: params.finish === true,
          },
          signal,
        );
      case Method.settings: {
        const cwd = params.cwd;
        const { resolveSettings } = await loadSdk();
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
        (queries ??= new Queries(peer)).start(params as unknown as StartParams, await loadSdk());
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
await stopAll();
process.exit(0);

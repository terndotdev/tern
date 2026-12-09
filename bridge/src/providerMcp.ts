// The Node provider adapter's view of a native Rust MCP session. The adapter receives
// the endpoint and resolved tool configuration as part of its open request.
import { type EnvironmentId, type ProviderInstanceId, McpServerTransport, type ThreadId } from "@t3tools/contracts";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as Effect from "effect/Effect";
import * as Schema from "effect/Schema";
import * as Scope from "effect/Scope";
import { compactT3McpToolOutput, MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH } from "@t3tools/shared/toolOutput";

import { ErrorCode, RpcError } from "./protocol.ts";

const Config = Schema.Struct({
  environmentId: Schema.String,
  providerSessionId: Schema.String,
  endpoint: Schema.String,
  authorizationHeader: Schema.String,
  capabilities: Schema.Array(Schema.String),
  tools: Schema.Struct({
    servers: Schema.Array(Schema.Struct({ name: Schema.String, transport: McpServerTransport })),
    disabledSkills: Schema.Array(Schema.String),
  }),
});

export const configure = Effect.fn("tern.configureProviderMcp")(function* (
  config: unknown,
  threadId: ThreadId,
  providerInstanceId: ProviderInstanceId,
  scope: Scope.Closeable,
) {
  if (config === undefined) return Effect.void;
  const input = yield* Schema.decodeUnknownEffect(Config)(config).pipe(
    Effect.mapError(() => new RpcError(ErrorCode.invalidParams, "Invalid provider MCP configuration")),
  );
  const sessions = yield* McpProviderSessions.McpProviderSessions;
  const { servers, disabledSkills } = input.tools;
  const clear = Effect.gen(function* () {
    if ((yield* sessions.read(threadId))?.providerSessionId === input.providerSessionId) {
      yield* sessions.clear(threadId);
    }
  });
  yield* sessions.set({
    environmentId: input.environmentId as EnvironmentId,
    threadId,
    providerSessionId: input.providerSessionId,
    providerInstanceId,
    endpoint: input.endpoint,
    authorizationHeader: input.authorizationHeader,
    capabilities: new Set(input.capabilities),
    browserToolsAvailable: input.capabilities.includes("preview"),
    tools: {
      servers,
      disabledSkills,
      fingerprint: servers.length === 0 && disabledSkills.length === 0
        ? ""
        : JSON.stringify({ servers, disabledSkills }),
    },
  });
  yield* Scope.addFinalizer(scope, clear);
  return clear;
});

// Node adapters that do not receive complete MCP outputs from their agent can recover
// them from the same per-turn provider cache they used before the transport moved.
export const resultEpoch = Effect.fn("tern.providerMcpResultEpoch")(function* (
  fields: Record<string, unknown>,
) {
  const sessions = yield* McpProviderSessions.McpProviderSessions;
  const threadId = String(fields.threadId) as ThreadId;
  const config = yield* sessions.read(threadId);
  if (config === undefined || config.providerSessionId !== fields.credentialId) return null;
  return {
    epoch: yield* sessions.toolResultEpoch(threadId),
    images: yield* sessions.areToolResultImagesRecovered(config.providerInstanceId),
  };
});

export const rememberResult = Effect.fn("tern.rememberProviderMcpResult")(function* (
  fields: Record<string, unknown>,
) {
  const sessions = yield* McpProviderSessions.McpProviderSessions;
  const threadId = String(fields.threadId) as ThreadId;
  const id = fields.credentialId;
  if (typeof id !== "string" || typeof fields.epoch !== "number" ||
      typeof fields.tool !== "string" || typeof fields.result !== "object" ||
      fields.result === null || (yield* sessions.read(threadId))?.providerSessionId !== id) {
    return null;
  }
  const tool = fields.tool;
  const result = fields.result as Record<string, unknown>;
  let output = compactT3McpToolOutput(tool, result);
  if (fields.images === true && tool === "device_screenshot" && result.isError !== true) {
    const images = Array.isArray(result.content)
      ? result.content.filter((item) => item?.type === "image" && typeof item.data === "string" &&
          item.data.length <= MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH).slice(0, 1)
      : [];
    output = images.length > 0
      ? { content: images, structuredContent: result.structuredContent }
      : output;
  }
  if (output !== undefined) {
    yield* sessions.recordToolResult(threadId, tool, fields.input, output, {
      providerSessionId: id, epoch: fields.epoch,
    });
  }
  return null;
});

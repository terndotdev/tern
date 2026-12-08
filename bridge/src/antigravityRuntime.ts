// Upstream's Antigravity driver gets `makeAntigravityAcpRuntime` from here (`dev.mjs` and
// `pack.config.ts` redirect its import, and only its). A runtime tern-server asks for
// (`antigravity.prepareSpawn`) records the spawn instead of starting the agent; every other
// runtime the driver makes, for sign-in, models or text generation, is upstream's.

import * as Effect from "effect/Effect";

import { makeAntigravityAcpRuntime as makeUpstreamRuntime } from "#upstream/apps/server/src/provider/acp/AntigravityAcpSupport.ts";

import { capturedRuntime } from "./antigravitySessions.ts";

export * from "#upstream/apps/server/src/provider/acp/AntigravityAcpSupport.ts";

export const makeAntigravityAcpRuntime = ((input: Parameters<typeof makeUpstreamRuntime>[0]) => {
  const captured = capturedRuntime(input);
  return captured === undefined ? makeUpstreamRuntime(input) : Effect.succeed(captured);
}) as unknown as typeof makeUpstreamRuntime;

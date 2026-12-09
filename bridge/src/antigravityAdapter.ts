// Upstream's Antigravity driver gets `makeAntigravityAdapterV2` from here (`dev.mjs` and
// `pack.config.ts` redirect its import, and only its). The sessions run in tern-server, so the
// adapter the driver builds keeps what the sessions ask of the registry
// (`antigravitySessions.ts`) and opens none here.

import * as Effect from "effect/Effect";

import type { AntigravityAdapterV2Options } from "#upstream/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts";

import { registerAntigravityHooks, rustSessionAdapter } from "./antigravitySessions.ts";

export * from "#upstream/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts";

export const makeAntigravityAdapterV2 = Effect.fn("makeAntigravityAdapterV2")(function* (
  options: AntigravityAdapterV2Options,
) {
  yield* registerAntigravityHooks(options.instanceId, {
    ...(options.onSessionStarted === undefined ? {} : { onSessionStarted: options.onSessionStarted }),
    ...(options.onSessionEvent === undefined ? {} : { onSessionEvent: options.onSessionEvent }),
    defaultModel: options.defaultModel,
    managed: {
      withProcess: options.withProcess,
      makeRuntime: options.makeRuntime as never,
      profileDirectory: options.profileDirectory,
    },
  });
  return rustSessionAdapter(options.instanceId);
});

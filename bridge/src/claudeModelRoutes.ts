// Upstream's Claude driver gets `makeClaudeCodeModelRoutes` from here (`dev.mjs` and
// `pack.config.ts` redirect its import, and only its). Upstream's routes hold a turn or a text
// generation until the instance's first check settles. The bridge's instances never check
// (tern-server's registry does, `host.ts`), so the routes start settled: a Claude turn on the
// bridge's adapter and Claude's text generation get the catalog as it is, with no wait.

import * as Effect from "effect/Effect";

import { makeClaudeCodeModelRoutes as makeUpstreamRoutes } from "#upstream/apps/server/src/provider/ClaudeCodeModelRoutes.ts";

export * from "#upstream/apps/server/src/provider/ClaudeCodeModelRoutes.ts";

export const makeClaudeCodeModelRoutes = ((
  ...args: Parameters<typeof makeUpstreamRoutes>
) =>
  makeUpstreamRoutes(...args).pipe(
    Effect.tap((routes) => routes.settle),
  )) as unknown as typeof makeUpstreamRoutes;

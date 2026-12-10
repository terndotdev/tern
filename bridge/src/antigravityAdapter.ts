// Upstream's Antigravity driver gets `makeAntigravityAdapterV2` from here (`dev.mjs` and
// `pack.config.ts` redirect its import, and only its). Antigravity's sessions and their spawns
// run in tern-server (its registry's driver and ACP adapter), so the adapter the driver builds
// opens none here; the driver stays for Antigravity's text generation.

import { ProviderDriverKind, type ProviderInstanceId } from "@t3tools/contracts";
import type * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import * as Effect from "effect/Effect";

import type { AntigravityAdapterV2Options } from "#upstream/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts";

export * from "#upstream/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts";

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

export const makeAntigravityAdapterV2 = (options: AntigravityAdapterV2Options) =>
  Effect.succeed(rustSessionAdapter(options.instanceId));

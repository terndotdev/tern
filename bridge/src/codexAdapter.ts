// The upstream Codex drivers still build provider status, sign-in and text
// generation. Their session adapter is a stand-in because tern-server runs
// every Codex session itself.
import { ProviderDriverKind, type ProviderInstanceId } from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";

import type { ProviderAdapterV2 } from "@t3tools/provider-core/server/ProviderAdapter";

export type CodexAdapterV2DriverEnv = never;

// Registry hydration also loads the upstream infrastructure layer.
export const layerAppServerClientFactory = Layer.empty;

export const createCodexAdapterV2 = ({ instanceId }: { instanceId: ProviderInstanceId }) => {
  const elsewhere = Effect.die(new Error("Codex sessions run in tern-server"));
  return Effect.succeed<ProviderAdapterV2["Service"]>({
    instanceId,
    driver: ProviderDriverKind.make("codex"),
    getCapabilities: () => elsewhere,
    planSelectionTransition: () => elsewhere,
    openSession: () => elsewhere,
  });
};

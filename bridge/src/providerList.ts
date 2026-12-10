// The providers tern-server's registry lists (`providers.list`), for what still routes in the
// bridge: text generation's choice of provider and its fallback, and the source control writer's
// model. The registry itself runs in Rust (step 18o of docs/bridge-to-rust.md), so the bridge
// reads the same rows the client sees instead of checking the providers it hosts.
//
// - `providerRegistryLayer`: upstream's `ProviderRegistry`, as far as the bridge reads it
//   (`getProviders`).
// - `routingInstancesLayer`: the instance registry text generation routes on. It lists Rust's
//   rows, and a Codex instance's requests end with `RoutedToRust`, so Rust prepares and runs them
//   with its own Codex driver, which alone holds managed Codex's ChatGPT sign-in. Every other
//   instance is the hosted one.

import {
  type ModelSelection,
  type ProviderInstanceId,
  ServerProvider,
  TextGenerationError,
} from "@t3tools/contracts";
import type { ProviderInstance } from "@t3tools/provider-core/server/driver";
import type { ProviderTextGeneration } from "@t3tools/provider-core/server/textGeneration";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import * as ProviderInstanceRegistry from "#upstream/apps/server/src/provider/ProviderInstanceRegistry.ts";
import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";

import type { AskServer } from "./host.ts";
import { PREPARE, PREPARED_OPERATIONS } from "./textGenerationLaunch.ts";

const decodeProviders = Schema.decodeUnknownEffect(Schema.toCodecJson(Schema.Array(ServerProvider)));

/** The providers Rust lists now; none when Rust cannot be asked. */
const rustProviders = (ask: AskServer): Effect.Effect<ReadonlyArray<ServerProvider>> =>
  Effect.tryPromise(() => ask("providers.list", {})).pipe(
    Effect.flatMap(decodeProviders),
    Effect.tapCause((cause) => Effect.logWarning("providers.list failed", cause)),
    Effect.orElseSucceed((): ReadonlyArray<ServerProvider> => []),
  );

const moved = (method: string) =>
  Effect.die(new Error(`ProviderRegistry.${method} runs in tern-server`));

/** `ProviderRegistry` reading Rust's list. Refreshes are Rust's, so the bridge asks for none. */
export const providerRegistryLayer = (ask: AskServer) =>
  Layer.succeed(ProviderRegistry.ProviderRegistry, {
    getProviders: rustProviders(ask),
    refresh: () => moved("refresh"),
    refreshInstance: () => moved("refreshInstance"),
    reloadSecretsAndRefresh: () => moved("reloadSecretsAndRefresh"),
    rebuildMissingAndRefresh: moved("rebuildMissingAndRefresh"),
    applySecretAndRefresh: () => moved("applySecretAndRefresh"),
    refreshAfterUpdate: () => moved("refreshAfterUpdate"),
    refreshWorkspaceSnapshot: () => moved("refreshWorkspaceSnapshot"),
  } as unknown as ProviderRegistry.ProviderRegistry["Service"]);

/** The defect a request routed to a Codex instance ends with: Rust prepares and runs it. */
export class RoutedToRust {
  readonly value: { readonly modelSelection: ModelSelection; readonly linkedContext?: string };
  constructor(value: RoutedToRust["value"]) {
    this.value = value;
  }
}

interface RoutedInput {
  readonly modelSelection: ModelSelection;
  readonly linkedContext?: string | undefined;
  readonly [PREPARE]?: true;
}

/** A Codex instance's text generation: every request Rust can run goes there. */
const codexInRust = (): ProviderTextGeneration => {
  const route = (operation: string) => (input: RoutedInput) =>
    input[PREPARE] === true && (PREPARED_OPERATIONS as ReadonlyArray<string>).includes(operation)
      ? Effect.die(
          new RoutedToRust({
            modelSelection: input.modelSelection,
            ...(input.linkedContext === undefined ? {} : { linkedContext: input.linkedContext }),
          }),
        )
      : Effect.fail(
          new TextGenerationError({
            operation: operation as never,
            detail: "Codex runs in tern-server, which does not run this request yet.",
          }),
        );
  return new Proxy({} as ProviderTextGeneration, {
    get: (_, operation) => route(String(operation)),
  });
};

/** A stand-in instance for a row Rust lists, for routing to read its snapshot. */
const listed = (provider: ServerProvider): ProviderInstance =>
  ({
    instanceId: provider.instanceId,
    driverKind: provider.driver,
    enabled: provider.enabled,
    snapshot: { getSnapshot: Effect.succeed(provider) },
  }) as unknown as ProviderInstance;

/**
 * The instance registry text generation routes on, over the hosted one: Rust's rows, and Codex's
 * requests ended for Rust.
 */
export const routingInstancesLayer = (ask: AskServer) =>
  Layer.effect(
    ProviderInstanceRegistry.ProviderInstanceRegistry,
    Effect.gen(function* () {
      const hosted = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
      return {
        ...hosted,
        listInstances: rustProviders(ask).pipe(Effect.map((providers) => providers.map(listed))),
        getInstance: (instanceId: ProviderInstanceId) =>
          Effect.gen(function* () {
            const row = (yield* rustProviders(ask)).find(
              (provider) => provider.instanceId === instanceId,
            );
            if (row?.driver === "codex") {
              return { ...listed(row), textGeneration: codexInRust() } as ProviderInstance;
            }
            return yield* hosted.getInstance(instanceId);
          }),
      };
    }),
  );

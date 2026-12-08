// Text generation in the source control runtime. Upstream's `TextGeneration` still routes
// each request here (the text generators, the fallback when the chosen provider cannot run,
// the installation gate) and runs it for every provider but Claude and Codex, whose requests
// Rust runs (`crates/server-text-generation`) with the launch `textGenerationLaunch.ts`
// prepares:
//
// - `textGeneration.prepare {operation, input}`, for Rust's callers (thread titles and a
//   launch's branch name): answers `{exit: "success", value}` or `{exit: "failure", error}`
//   when the request ran here, and `{exit: "prepared", prepared}` when Rust runs it. An input
//   without `modelSelection` uses the source control writer's, resolved for its `projectId`
//   as upstream's launch resolves it for a branch name (`generateBranchNameFor`).
// - The Git actions, which still run here, get a `TextGeneration` that prepares the same way
//   and asks Rust `textGeneration.run {operation, input, prepared}`.

import { ModelSelection, ProjectId, TextGenerationError } from "@t3tools/contracts";
import { resolveProjectSettings } from "@t3tools/shared/projectSettings";
import type { ProviderTextGeneration } from "@t3tools/provider-core/server/textGeneration";
import * as Context from "effect/Context";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Schema from "effect/Schema";

import * as ProviderRegistry from "#upstream/apps/server/src/provider/ProviderRegistry.ts";
import * as ServerSettings from "#upstream/apps/server/src/serverSettings.ts";
import * as TextGeneration from "#upstream/apps/server/src/textGeneration/TextGeneration.ts";
import * as TextGenerators from "#upstream/apps/server/src/textGeneration/TextGenerators.ts";

import type { AskServer } from "./host.ts";
import { ErrorCode, RpcError } from "./protocol.ts";
import { type Launch, PREPARE, PREPARED_OPERATIONS, Prepared } from "./textGenerationLaunch.ts";

type PreparedOperation = (typeof PREPARED_OPERATIONS)[number];

/** Upstream's `TextGeneration`, whose Claude and Codex requests can be prepared. */
export class UpstreamTextGeneration extends Context.Service<
  UpstreamTextGeneration,
  ProviderTextGeneration
>()("tern/bridge/UpstreamTextGeneration") {}

const isTextGenerationError = Schema.is(TextGenerationError);
const decodeModelSelection = Schema.decodeUnknownEffect(Schema.toCodecJson(ModelSelection));
const encodeError = Schema.encodeUnknownEffect(Schema.toCodecJson(TextGenerationError));
const decodeError = Schema.decodeUnknownEffect(Schema.toCodecJson(TextGenerationError));

type Routed =
  | { readonly value: unknown }
  | { readonly prepared: Prepared["value"] };

/** `operation` through upstream's routing: its result, or the launch Rust runs it with. */
const routed = (
  upstream: ProviderTextGeneration,
  operation: PreparedOperation,
  input: Record<string, unknown>,
): Effect.Effect<Routed, TextGenerationError> =>
  (upstream[operation] as (input: unknown) => Effect.Effect<unknown, TextGenerationError>)({
    ...input,
    [PREPARE]: true,
  }).pipe(
    Effect.map((value): Routed => ({ value })),
    Effect.catchDefect((defect) =>
      defect instanceof Prepared ? Effect.succeed<Routed>({ prepared: defect.value }) : Effect.die(defect),
    ),
  );

/** The source control writer's model for `projectId`, as `generateBranchNameFor` resolves it. */
const writerModelSelection = (projectId: ProjectId | null) =>
  Effect.gen(function* () {
    const settingsService = yield* ServerSettings.ServerSettingsService;
    const settings = resolveProjectSettings(yield* settingsService.getSettings, projectId).settings;
    return settings.sourceControlWriterModelSelection === null
      ? settings.textGenerationModelSelection
      : ServerSettings.resolveSourceControlWriterModelSelection(
          settings,
          yield* (yield* ProviderRegistry.ProviderRegistry).getProviders,
          projectId,
        );
  });

const invalid = (method: string) => (error: unknown) =>
  new RpcError(ErrorCode.invalidParams, `${method}: ${String(error)}`);

/** `textGeneration.prepare {operation, input}`. */
const prepare = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const operation = fields.operation as PreparedOperation;
    const input = fields.input as Record<string, unknown> | undefined | null;
    if (!PREPARED_OPERATIONS.includes(operation) || input === undefined || input === null) {
      return yield* Effect.fail(
        new RpcError(ErrorCode.invalidParams, `textGeneration.prepare: no operation ${String(operation)}`),
      );
    }
    const modelSelection =
      input.modelSelection === undefined
        ? yield* writerModelSelection(
            input.projectId == null ? null : ProjectId.make(String(input.projectId)),
          ).pipe(
            Effect.mapError(invalid("textGeneration.prepare")),
          )
        : yield* decodeModelSelection(input.modelSelection).pipe(
            Effect.mapError(invalid("textGeneration.prepare")),
          );
    const upstream = yield* UpstreamTextGeneration;
    const exit = yield* Effect.exit(routed(upstream, operation, { ...input, modelSelection }));
    if (Exit.isSuccess(exit)) {
      return "prepared" in exit.value
        ? { exit: "prepared", prepared: exit.value.prepared }
        : { exit: "success", value: exit.value.value };
    }
    const error = Exit.findErrorOption(exit);
    if (Option.isSome(error) && isTextGenerationError(error.value)) {
      return { exit: "failure", error: yield* encodeError(error.value) };
    }
    return yield* Effect.failCause(exit.cause);
  });

/** Runs a prepared request in Rust: its result, or its `TextGenerationError`. */
const runInRust = (
  ask: AskServer,
  operation: PreparedOperation,
  input: Record<string, unknown>,
  prepared: Launch,
) =>
  Effect.tryPromise({
    try: (signal) => ask("textGeneration.run", { operation, input, prepared }, signal),
    catch: (cause) =>
      new TextGenerationError({ operation, detail: "Text generation failed.", cause }),
  }).pipe(
    Effect.flatMap((answer) => {
      const { exit, value, error } = answer as {
        readonly exit: string;
        readonly value?: unknown;
        readonly error?: unknown;
      };
      if (exit === "success") return Effect.succeed(value);
      return decodeError(error).pipe(
        Effect.orElseSucceed(
          () => new TextGenerationError({ operation, detail: "Text generation failed." }),
        ),
        Effect.flatMap(Effect.fail),
      );
    }),
  );

/**
 * `TextGeneration` for the Git actions: upstream's, with Claude's and
 * Codex's requests run in Rust. It needs what `TextGeneration.layer` needs.
 */
export const makeTextGenerationLayer = (ask: AskServer) => {
  const upstream = Layer.effect(UpstreamTextGeneration, TextGeneration.make).pipe(
    Layer.provideMerge(TextGenerators.layer),
  );
  const viaRust = Layer.effect(
    TextGeneration.TextGeneration,
    Effect.gen(function* () {
      const service = yield* UpstreamTextGeneration;
      const run =
        (operation: PreparedOperation) =>
        (input: Record<string, unknown>) =>
          routed(service, operation, input).pipe(
            Effect.flatMap((result) =>
              "prepared" in result
                ? runInRust(ask, operation, input, result.prepared)
                : Effect.succeed(result.value),
            ),
          );
      return TextGeneration.TextGeneration.of({
        ...service,
        ...Object.fromEntries(PREPARED_OPERATIONS.map((operation) => [operation, run(operation)])),
      } as ProviderTextGeneration);
    }),
  );
  return viaRust.pipe(Layer.provideMerge(upstream));
};

export const textGenerationMethods: Record<
  string,
  (fields: Record<string, unknown>) => Effect.Effect<unknown, unknown, any>
> = {
  "textGeneration.prepare": prepare,
};

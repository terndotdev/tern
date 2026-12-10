// Claude's text generation as its driver builds it, with the launch Rust runs it with
// (`crates/server-text-generation`). `dev.mjs` and the packer hand this file to the driver in
// place of upstream's `ClaudeTextGeneration.ts`. Codex's runs in tern-server, whose registry
// prepares its launch.
//
// What depends on the instance stays here, where the driver and its model catalog live: the
// executable, the environment, the model and effort the catalog resolves, and Claude's
// settings. A request marked `PREPARE` ends with the `Prepared` defect carrying that launch, so
// `textGeneration.ts` gets it after upstream's routing chose the instance; Rust writes the
// prompt, runs the CLI and reads its answer. Unmarked requests (review guides, transcription)
// still run upstream's code here.

import { type ClaudeSettings, type ModelSelection, TextGenerationError } from "@t3tools/contracts";
import type { ProviderTextGeneration } from "@t3tools/provider-core/server/textGeneration";
import {
  getModelSelectionBooleanOptionValue,
  getModelSelectionStringOptionValue,
  getProviderOptionDescriptors,
} from "@t3tools/shared/model";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Path from "effect/Path";

import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import { readClaudeLaunchArgSettings } from "#upstream/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts";
import {
  BUNDLED_CLAUDE_MODEL_CATALOG,
  type ClaudeModelCatalog,
  getClaudeCatalogModelCapabilities,
  normalizeClaudeCatalogEffort,
  resolveClaudeCatalogApiModelId,
  resolveClaudeCatalogEffort,
  resolveClaudeModelSlug,
  scopeClaudeModelCatalog,
} from "#upstream/apps/server/src/provider/ClaudeModelCatalog.ts";
import {
  hasClaudeManagedMcpConfig,
  makeClaudeEnvironment,
} from "#upstream/apps/server/src/provider/Drivers/ClaudeHome.ts";
import * as UpstreamClaude from "#upstream/apps/server/src/textGeneration/ClaudeTextGeneration.ts";

/** Marks a request whose launch Rust runs; upstream's routing passes the input on whole. */
export const PREPARE = Symbol.for("tern/textGeneration/prepare");

/** A prepared request: the driver that runs it and the instance's launch. */
export interface Launch {
  readonly driver: "claudeAgent";
  readonly launch: Record<string, unknown>;
}

/** The defect a marked request ends with, past upstream's routing. */
export class Prepared {
  readonly value: Launch & {
    readonly modelSelection: ModelSelection;
    readonly linkedContext?: string;
  };
  constructor(value: Prepared["value"]) {
    this.value = value;
  }
}

/** The operations Rust runs. */
export const PREPARED_OPERATIONS = [
  "generateCommitMessage",
  "generatePrContent",
  "generateBranchName",
  "generateThreadTitle",
] as const;

type PreparedOperation = (typeof PREPARED_OPERATIONS)[number];

interface PreparedInput {
  readonly cwd: string;
  readonly modelSelection: ModelSelection;
  readonly linkedContext?: string | undefined;
  readonly [PREPARE]?: true;
}

const withPrepare = (
  base: ProviderTextGeneration,
  launch: (
    operation: PreparedOperation,
    input: PreparedInput,
  ) => Effect.Effect<Launch, TextGenerationError>,
): ProviderTextGeneration => {
  const wrap = (operation: PreparedOperation) => (input: PreparedInput) =>
    input[PREPARE] === true
      ? launch(operation, input).pipe(
          Effect.flatMap((prepared) =>
            Effect.die(
              new Prepared({
                ...prepared,
                modelSelection: input.modelSelection,
                ...(input.linkedContext === undefined ? {} : { linkedContext: input.linkedContext }),
              }),
            ),
          ),
        )
      : (base[operation] as (input: PreparedInput) => Effect.Effect<never, TextGenerationError>)(input);
  return {
    ...base,
    ...Object.fromEntries(PREPARED_OPERATIONS.map((operation) => [operation, wrap(operation)])),
  } as ProviderTextGeneration;
};

/** `makeClaudeTextGeneration`, preparing what `runClaudeJson` reads of the instance. */
export const makeClaudeTextGeneration = Effect.fn("tern.makeClaudeTextGeneration")(function* (
  claudeSettings: ClaudeSettings,
  environment?: NodeJS.ProcessEnv,
  modelCatalog: Effect.Effect<ClaudeModelCatalog> = Effect.succeed(BUNDLED_CLAUDE_MODEL_CATALOG),
  routeModelCatalog: (
    catalog: ClaudeModelCatalog,
    cwd: string,
  ) => Effect.Effect<ClaudeModelCatalog> = Effect.succeed,
) {
  const base = yield* UpstreamClaude.makeClaudeTextGeneration(
    claudeSettings,
    environment,
    modelCatalog,
    routeModelCatalog,
  );
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const serverConfig = yield* ServerConfig.ServerConfig;
  const claudeEnvironment = yield* makeClaudeEnvironment(claudeSettings, environment);
  const scopedModelCatalog = modelCatalog.pipe(
    Effect.map((catalog) => scopeClaudeModelCatalog(catalog, claudeSettings.customModels)),
  );
  // One fixed folder: Claude Code keeps a ~/.claude/projects entry for every cwd it runs in.
  const titleDirectory = path.join(serverConfig.providerStatusCacheDir, "claude-title");
  return withPrepare(base, (operation, input) =>
    Effect.gen(function* () {
      const workingDirectory = operation === "generateThreadTitle" ? titleDirectory : input.cwd;
      const catalog = yield* routeModelCatalog(yield* scopedModelCatalog, workingDirectory);
      const modelSelection = {
        ...input.modelSelection,
        model: resolveClaudeModelSlug(catalog, input.modelSelection.model),
      };
      const descriptors = getProviderOptionDescriptors({
        caps: getClaudeCatalogModelCapabilities(catalog, modelSelection.model),
        selections: modelSelection.options,
      });
      const findDescriptor = (id: string) => descriptors.find((descriptor) => descriptor.id === id);
      const effort = normalizeClaudeCatalogEffort(
        catalog,
        resolveClaudeCatalogEffort(
          catalog,
          modelSelection.model,
          getModelSelectionStringOptionValue(modelSelection, "effort"),
        ),
        modelSelection.model,
      );
      const ultracode = findDescriptor("ultracode")?.currentValue;
      // Only a chosen value; otherwise Claude Code's own default applies, as in chat turns.
      const thinking =
        findDescriptor("thinking")?.type === "boolean"
          ? getModelSelectionBooleanOptionValue(modelSelection, "thinking")
          : undefined;
      const fastModeDescriptor = findDescriptor("fastMode");
      const fastMode =
        fastModeDescriptor?.type === "boolean" ? fastModeDescriptor.currentValue : undefined;
      const launchArgSettings = yield* readClaudeLaunchArgSettings({
        settings: claudeSettings,
        cwd: input.cwd,
        fileSystem,
        path,
      }).pipe(
        Effect.mapError(
          (cause) => new TextGenerationError({ operation, detail: cause.message, cause }),
        ),
      );
      const settings = {
        ...launchArgSettings,
        disableAllHooks: true,
        ...(typeof thinking === "boolean" ? { alwaysThinkingEnabled: thinking } : {}),
        ...(fastMode ? { fastMode: true } : {}),
        ...(typeof ultracode === "boolean" ? { ultracode } : {}),
      };
      // managed-mcp.json already isolates servers and makes Claude reject --strict-mcp-config.
      const managedMcpConfig = yield* hasClaudeManagedMcpConfig().pipe(
        Effect.provideService(FileSystem.FileSystem, fileSystem),
      );
      return {
        driver: "claudeAgent" as const,
        launch: {
          binary: claudeSettings.binaryPath || "claude",
          env: claudeEnvironment,
          titleDirectory,
          model: resolveClaudeCatalogApiModelId(catalog, modelSelection),
          effort: effort ?? null,
          settings: JSON.stringify(settings),
          strictMcpConfig: !managedMcpConfig,
        },
      };
    }),
  );
});

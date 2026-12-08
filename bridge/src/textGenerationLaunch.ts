// Claude's and Codex's text generation as their drivers build it, with the launch Rust runs
// them with (`crates/server-text-generation`). `dev.mjs` and the packer hand this file to the
// drivers in place of upstream's `ClaudeTextGeneration.ts` and `CodexTextGeneration.ts`.
//
// What depends on the instance stays here, where the driver and its model catalog live: the
// executable, the environment, the model and effort the catalog resolves, and Claude's
// settings. A request marked `PREPARE` ends with the `Prepared` defect carrying that launch, so
// `textGeneration.ts` gets it after upstream's routing chose the instance; Rust writes the
// prompt, runs the CLI and reads its answer. Unmarked requests (review guides, transcription)
// still run upstream's code here.

import {
  type ClaudeSettings,
  type CodexSettings,
  DEFAULT_TEXT_GENERATION_REASONING_EFFORT,
  type ModelSelection,
  type ServerProviderModel,
  TextGenerationError,
} from "@t3tools/contracts";
import type { ProviderTextGeneration } from "@t3tools/provider-core/server/textGeneration";
import { expandHomePath } from "@t3tools/provider-core/server/pathExpansion";
import * as HostProcess from "@t3tools/shared/HostProcess";
import {
  codexModelFamily,
  getModelSelectionBooleanOptionValue,
  getModelSelectionStringOptionValue,
  getProviderOptionDescriptors,
  readCustomModelEntries,
} from "@t3tools/shared/model";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Path from "effect/Path";

import { getCodexServiceTierOptionValue } from "#upstream/apps/server/src/codexModelOptions.ts";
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
import { codexAppServerEnvironment } from "#upstream/apps/server/src/provider/CodexProvider.ts";
import {
  codexExecLaunchArgs,
  codexMcpListLaunchArgs,
  resolveCodexLaunchArgs,
} from "#upstream/apps/server/src/provider/codexLaunchArgs.ts";
import {
  hasClaudeManagedMcpConfig,
  makeClaudeEnvironment,
} from "#upstream/apps/server/src/provider/Drivers/ClaudeHome.ts";
import * as UpstreamClaude from "#upstream/apps/server/src/textGeneration/ClaudeTextGeneration.ts";
import * as UpstreamCodex from "#upstream/apps/server/src/textGeneration/CodexTextGeneration.ts";

/** Marks a request whose launch Rust runs; upstream's routing passes the input on whole. */
export const PREPARE = Symbol.for("tern/textGeneration/prepare");

/** A prepared request: the driver that runs it and the instance's launch. */
export interface Launch {
  readonly driver: "claudeAgent" | "codex";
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

/** `makeCodexTextGeneration`, preparing what `runCodexJson` reads of the instance. */
export const makeCodexTextGeneration = Effect.fn("tern.makeCodexTextGeneration")(function* (
  codexConfig: CodexSettings,
  environment?: NodeJS.ProcessEnv,
  getModels: Effect.Effect<ReadonlyArray<ServerProviderModel>> = Effect.succeed([]),
  resolveRuntime?: Parameters<typeof UpstreamCodex.makeCodexTextGeneration>[3],
) {
  const base = yield* UpstreamCodex.makeCodexTextGeneration(
    codexConfig,
    environment,
    getModels,
    resolveRuntime,
  );
  // A managed runtime lends its credentials only inside its own runner, so it runs here.
  if (resolveRuntime !== undefined) return base;
  const resolvedEnvironment = environment ?? process.env;
  return withPrepare(base, (_operation, input) =>
    Effect.gen(function* () {
      const modelSelection = input.modelSelection;
      const models = yield* getModels;
      const requestedModel = modelSelection.model;
      const listed = models.filter((candidate) => !candidate.isCustom);
      // An unlisted slug is one this account can't run, e.g. gpt-6-luna on a ChatGPT login.
      const requestedFamily = codexModelFamily(requestedModel);
      const matchedModel =
        models.find((candidate) => candidate.slug === requestedModel)?.slug ??
        // Managed snapshots omit configured custom models; send those as requested.
        readCustomModelEntries(codexConfig.customModels).find(
          (entry) => entry.slug === requestedModel,
        )?.slug ??
        listed.find((candidate) => codexModelFamily(candidate.slug) === requestedFamily)?.slug;
      const model =
        matchedModel ??
        listed.find((candidate) => candidate.isDefault)?.slug ??
        listed.find((candidate) => !candidate.isLegacy)?.slug ??
        listed[0]?.slug ??
        requestedModel;
      // The selection's options were chosen for the requested model and may not fit a fallback.
      const fellBack = matchedModel === undefined && model !== requestedModel;
      const launchArgs = resolveCodexLaunchArgs(codexConfig.launchArgs, resolvedEnvironment);
      const reasoningEffort =
        (fellBack
          ? undefined
          : getModelSelectionStringOptionValue(modelSelection, "reasoningEffort")) ??
        DEFAULT_TEXT_GENERATION_REASONING_EFFORT;
      const serviceTier = fellBack ? undefined : getCodexServiceTierOptionValue(modelSelection);
      const env = {
        ...codexAppServerEnvironment(resolvedEnvironment),
        ...(codexConfig.homePath
          ? {
              CODEX_HOME: expandHomePath(codexConfig.homePath, yield* HostProcess.HomeDirectory),
            }
          : {}),
      };
      return {
        driver: "codex" as const,
        launch: {
          binary: codexConfig.binaryPath || "codex",
          env,
          model,
          reasoningEffort,
          serviceTier: serviceTier ?? null,
          mcpListLaunchArgs: codexMcpListLaunchArgs(launchArgs),
          execLaunchArgs: codexExecLaunchArgs(launchArgs),
        },
      };
    }),
  );
});

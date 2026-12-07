// Wraps upstream's AntigravityDriver to add `setupMode: "existing"`, which
// runs the user's own `agy` CLI against their ~/.gemini and macOS Keychain
// (`-s gemini -a antigravity`) instead of isolating GEMINI_HOME and forcing
// `agy acp --login` code paste. When `setupMode` is unset or `"managed"`,
// everything delegates unchanged to upstream's AntigravityDriver.

import { createHash } from "node:crypto";

import {
  AntigravitySettings,
  ProviderDriverKind,
  ProviderSetupError,
  type ServerProvider,
} from "@t3tools/contracts";
import { makeAcpAdapterV2 } from "@t3tools/provider-acp/server/adapter";
import type * as AcpSessionRuntime from "@t3tools/provider-acp/server/AcpSessionRuntime";
import { makeAcpNativeLoggerFactory } from "@t3tools/provider-acp/server/nativeLogging";
import { collectUint8StreamText } from "@t3tools/provider-core/server/collectStreamText";
import {
  defaultProviderContinuationIdentity,
  type ProviderDriver,
  type ProviderInstance,
} from "@t3tools/provider-core/server/driver";
import { mergeProviderInstanceEnvironment } from "@t3tools/provider-core/server/instanceEnvironment";
import { withInstanceIdentity } from "@t3tools/provider-core/server/instanceIdentity";
import * as ModelCatalog from "@t3tools/provider-core/server/ModelCatalog";
import { expandHomePath } from "@t3tools/provider-core/server/pathExpansion";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as ProviderEventLoggers from "@t3tools/provider-core/server/ProviderEventLoggers";
import * as ProviderHost from "@t3tools/provider-core/server/ProviderHost";
import type { ServerProviderDraft } from "@t3tools/provider-core/server/snapshotProbe";
import { makeUnavailableUsageLimits } from "@t3tools/provider-core/server/usageLimits";
import * as HostProcess from "@t3tools/shared/HostProcess";
import { resolveSelfInvocation } from "@t3tools/shared/nodeRuntime";
import { resolveCommandPath } from "@t3tools/shared/shell";
import * as DateTime from "effect/DateTime";
import * as Deferred from "effect/Deferred";
import * as Digest from "effect/crypto/Digest";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Option from "effect/Option";
import * as Path from "effect/Path";
import * as Ref from "effect/Ref";
import * as Schema from "effect/Schema";
import * as Scope from "effect/Scope";
import * as Stream from "effect/Stream";
import * as ChildProcess from "effect/process/ChildProcess";
import * as ChildProcessSpawner from "effect/process/ChildProcessSpawner";
import type * as AcpErrors from "effect-acp/errors";

import {
  makeAntigravityAcpAdapterFlavor,
  type AntigravityAdapterV2RuntimeInput,
} from "#upstream/apps/server/src/orchestration-v2/Adapters/AntigravityAdapterV2.ts";
import {
  antigravityModelOptions,
  antigravityServesT3Code,
  antigravitySessionMode,
  antigravityThinkingConfig,
  makeAntigravityAcpRuntime,
  OPEN_MODEL_ACCESS_RELEASE,
} from "#upstream/apps/server/src/provider/acp/AntigravityAcpSupport.ts";
import {
  antigravityAuthUsesBrowser,
  isAntigravitySignInRequiredError,
  resolveAntigravityInstanceDirectories,
} from "#upstream/apps/server/src/provider/antigravityAuthSupport.ts";
import * as AntigravityInstallation from "#upstream/apps/server/src/provider/AntigravityInstallation.ts";
import {
  AntigravityProbeIncompatibility,
  makeAntigravityProvider,
} from "#upstream/apps/server/src/provider/AntigravityProvider.ts";
import {
  AntigravityDriver,
  type AntigravityDriverEnv,
} from "#upstream/apps/server/src/provider/Drivers/AntigravityDriver.ts";
import {
  discoverAntigravitySkills,
  resolveAntigravityUserHome,
} from "#upstream/apps/server/src/provider/Drivers/AntigravitySkills.ts";
import * as AntigravityUsage from "#upstream/apps/server/src/provider/Drivers/AntigravityUsage.ts";
import { ProviderDriverError } from "#upstream/apps/server/src/provider/Errors.ts";
import { brokenRuntimeError } from "#upstream/apps/server/src/provider/providerCompatibility.ts";
import {
  isAntigravityTextGenerationAvailable,
  makeAntigravityTextGeneration,
} from "#upstream/apps/server/src/textGeneration/AntigravityTextGeneration.ts";
import * as SecureRandom from "effect/crypto/SecureRandom";

import { watchLocalAntigravityPromptOutcome } from "./antigravityTurnOutcome.ts";
import {
  attachAntigravityUsageLimits,
  probeAgyUsageLimits,
} from "./antigravityUsageLimits.ts";

const DRIVER = ProviderDriverKind.make("antigravity");
const KEYCHAIN_SERVICE = "gemini";
const KEYCHAIN_ACCOUNT = "antigravity";
const GO_KEYRING_BASE64_PREFIX = "go-keyring-base64:";
const SECURITY_BIN = "/usr/bin/security";

const AntigravitySetupMode = Schema.Literals(["existing", "managed"]);
export const AntigravityLocalSettings = AntigravitySettings.mapFields((fields) => ({
  ...fields,
  setupMode: Schema.optionalKey(AntigravitySetupMode),
}));
export type AntigravityLocalSettings = typeof AntigravityLocalSettings.Type;

interface LocalAuthState {
  readonly authenticated: boolean;
  readonly accountKey?: string;
  readonly email?: string;
  readonly label?: string;
  readonly tokenPath?: string;
}

const SIGNED_OUT: LocalAuthState = { authenticated: false };

export interface InitialCatalogLatchState {
  readonly phase: "idle" | "in-flight" | "loaded";
  readonly epoch: number;
  readonly attempt: number;
}

/**
 * Deduplicates background initial model discovery while allowing retries after
 * failures, timeouts, defects, interruptions, or sign-out/auth-required events.
 */
export const makeInitialCatalogLatch = Effect.fn("AntigravityLocal.makeInitialCatalogLatch")(
  function* (scope: Scope.Scope) {
    const stateRef = yield* Ref.make<InitialCatalogLatchState>({
      phase: "idle",
      epoch: 0,
      attempt: 0,
    });

    const currentEpoch = Ref.get(stateRef).pipe(Effect.map((state) => state.epoch));

    const reset = Ref.update(stateRef, (state) => ({
      phase: "idle" as const,
      epoch: state.epoch + 1,
      attempt: state.attempt,
    }));

    const markLoaded = (epoch: number) =>
      Ref.update(stateRef, (state) =>
        state.epoch === epoch ? { ...state, phase: "loaded" as const } : state,
      );

    const releaseInFlight = (epoch: number, attempt: number) =>
      Ref.update(stateRef, (state) =>
        state.phase === "in-flight" && state.epoch === epoch && state.attempt === attempt
          ? { ...state, phase: "idle" as const }
          : state,
      );

    const trigger = (run: (epoch: number) => Effect.Effect<unknown, unknown>) =>
      Effect.uninterruptible(
        Effect.gen(function* () {
          const claimed = yield* Ref.modify(stateRef, (state) => {
            if (state.phase !== "idle") {
              return [
                Option.none<{ readonly epoch: number; readonly attempt: number }>(),
                state,
              ] as const;
            }
            const attempt = state.attempt + 1;
            return [
              Option.some({ epoch: state.epoch, attempt }),
              { phase: "in-flight" as const, epoch: state.epoch, attempt },
            ] as const;
          });
          if (Option.isNone(claimed)) return false;
          const { epoch, attempt } = claimed.value;
          const work = Effect.uninterruptible(
            Effect.gen(function* () {
              const current = yield* Ref.get(stateRef);
              if (current.epoch !== epoch || current.attempt !== attempt) return;
              yield* Effect.interruptible(run(epoch));
            }).pipe(Effect.onExit(() => releaseInFlight(epoch, attempt))),
          ).pipe(Effect.ignoreCause);
          yield* Effect.forkIn(work, scope);
          return true;
        }),
      );

    return {
      state: Ref.get(stateRef),
      currentEpoch,
      reset,
      markLoaded,
      trigger,
    } as const;
  },
);

/** Decodes a value from `security find-generic-password -w` or the fallback file. */
function decodeKeyringValue(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith(GO_KEYRING_BASE64_PREFIX)) {
    const encoded = trimmed.slice(GO_KEYRING_BASE64_PREFIX.length).trim();
    try {
      return Buffer.from(encoded, "base64").toString("utf8");
    } catch {
      return null;
    }
  }
  return trimmed;
}

/** Parses `agy`'s `StoredToken` JSON into auth state without exposing tokens. */
function parseStoredToken(raw: string): LocalAuthState | null {
  const decoded = decodeKeyringValue(raw);
  if (decoded === null) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(decoded);
  } catch {
    return null;
  }
  if (typeof parsed !== "object" || parsed === null) return null;
  const record = parsed as Record<string, unknown>;
  const token = record.token;
  if (typeof token !== "object" || token === null) return null;
  const tokenRecord = token as Record<string, unknown>;
  const nonEmpty = (value: unknown): string | undefined =>
    typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
  const credential = nonEmpty(tokenRecord.refresh_token) ?? nonEmpty(tokenRecord.access_token);
  if (!credential) return null;
  const email = nonEmpty(record.id_token_email);
  const label = nonEmpty(record.tier_display_name) ?? nonEmpty(record.user_tier);
  return {
    authenticated: true,
    // The CLI can omit the email. Keep an in-memory identity for that login.
    accountKey: email ?? createHash("sha256").update(credential).digest("hex"),
    ...(email ? { email } : {}),
    ...(label ? { label } : {}),
  };
}

function matchesUsageAccount(account: string): (token: Uint8Array) => boolean {
  return (token) => parseStoredToken(Buffer.from(token).toString("utf8"))?.accountKey === account;
}

/** Reads `agy`'s macOS Keychain entry via `/usr/bin/security`, or its fallback file. */
const readLocalAgyAuth = Effect.fn("AntigravityLocal.readAuth")(function* (input: {
  readonly userHome: string;
  readonly environment: NodeJS.ProcessEnv;
  readonly platform: NodeJS.Platform;
}): Effect.fn.Return<
  LocalAuthState,
  never,
  ChildProcessSpawner.ChildProcessSpawner | FileSystem.FileSystem | Path.Path
> {
  const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const forceFile =
    input.environment.AGY_CLI_FORCE_FILE_TOKEN_STORAGE?.trim().toLowerCase() === "true" ||
    input.environment.AGY_CLI_FORCE_FILE_TOKEN_STORAGE?.trim() === "1";
  const skipKeychain = input.environment.TERN_KEYCHAIN === "off" || forceFile;

  if (input.platform === "darwin" && !skipKeychain) {
    const keychainRaw = yield* Effect.scoped(
      Effect.gen(function* () {
        const child = yield* spawner.spawn(
          ChildProcess.make(
            SECURITY_BIN,
            ["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT, "-w"],
            {
              env: { PATH: "/usr/bin:/bin" },
              extendEnv: false,
              shell: false,
            },
          ),
        );
        const [stdout, exitCode] = yield* Effect.all(
          [
            collectUint8StreamText({ stream: child.stdout, maxBytes: 256 * 1024 }),
            child.exitCode,
          ],
          { concurrency: "unbounded" },
        );
        if (Number(exitCode) !== 0 || stdout.truncated) return null;
        return stdout.text;
      }),
    ).pipe(
      Effect.timeoutOption("5 seconds"),
      Effect.map((option) => (Option.isSome(option) ? option.value : null)),
      Effect.orElseSucceed(() => null),
    );
    if (keychainRaw !== null) {
      const parsed = parseStoredToken(keychainRaw);
      if (parsed !== null) return parsed;
    }
  }

  const geminiHome =
    input.environment.GEMINI_HOME && input.environment.GEMINI_HOME.trim().length > 0
      ? input.environment.GEMINI_HOME.trim()
      : path.join(input.userHome, ".gemini");
  const tokenFile = path.join(geminiHome, "antigravity-cli", "antigravity-oauth-token");
  const fileRaw = yield* fileSystem
    .readFileString(tokenFile)
    .pipe(Effect.orElseSucceed((): string | null => null));
  if (fileRaw !== null) {
    const parsed = parseStoredToken(fileRaw);
    if (parsed !== null) return { ...parsed, tokenPath: tokenFile };
  }
  return SIGNED_OUT;
});

/** Runs `<binary> --version` and extracts the semver-like token. */
const readLocalAgyVersion = Effect.fn("AntigravityLocal.readVersion")(function* (
  executablePath: string,
  environment: NodeJS.ProcessEnv,
): Effect.fn.Return<string | null, never, ChildProcessSpawner.ChildProcessSpawner> {
  const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
  return yield* Effect.scoped(
    Effect.gen(function* () {
      const child = yield* spawner.spawn(
        ChildProcess.make(executablePath, ["--version"], {
          env: { ...environment, AGY_CLI_DISABLE_AUTO_UPDATE: "true" },
          extendEnv: false,
          shell: false,
        }),
      );
      const [stdout, exitCode] = yield* Effect.all(
        [
          collectUint8StreamText({ stream: child.stdout, maxBytes: 4_096 }),
          child.exitCode,
        ],
        { concurrency: "unbounded" },
      );
      if (Number(exitCode) !== 0) return null;
      const token = stdout.text.trim().split(/\s+/u)[0];
      return token && token.length > 0 ? token : null;
    }),
  ).pipe(
    Effect.timeoutOption("5 seconds"),
    Effect.map((option) => (Option.isSome(option) ? option.value : null)),
    Effect.orElseSucceed(() => null),
  );
});

const STRIPPED_LOCAL_ENV_KEYS = new Set([
  "ELECTRON_RUN_AS_NODE",
  "CHROME_CRASHPAD_PIPE_NAME",
]);

const STRIPPED_MANAGED_USAGE_ENV_KEYS = new Set([
  "ELECTRON_RUN_AS_NODE",
  "CHROME_CRASHPAD_PIPE_NAME",
  "GEMINI_API_KEY",
  "GOOGLE_API_KEY",
  "GOOGLE_APPLICATION_CREDENTIALS",
  "GEMINI_HOME",
  "AGY_ACP_FORCE_FILE_STORAGE",
  "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
  "AGY_CLI_DISABLE_AUTO_UPDATE",
]);

function localAgyEnvironment(baseEnv: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (!STRIPPED_LOCAL_ENV_KEYS.has(key.toUpperCase())) {
      env[key] = value;
    }
  }
  env.AGY_CLI_DISABLE_AUTO_UPDATE = "true";
  return env;
}

function localUsageEnvironment(baseEnv: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env = localAgyEnvironment(baseEnv);
  if (baseEnv.TERN_KEYCHAIN === "off") {
    env.AGY_CLI_FORCE_FILE_TOKEN_STORAGE = "true";
  }
  return env;
}

function managedUsageEnvironment(baseEnv: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (!STRIPPED_MANAGED_USAGE_ENV_KEYS.has(key.toUpperCase())) {
      env[key] = value;
    }
  }
  env.SSH_CONNECTION = baseEnv.SSH_CONNECTION || "127.0.0.1 0 127.0.0.1 0";
  env.AGY_ACP_FORCE_FILE_STORAGE = "1";
  env.AGY_CLI_FORCE_FILE_TOKEN_STORAGE = "true";
  env.AGY_CLI_DISABLE_AUTO_UPDATE = "true";
  return env;
}

const createLocalAgyInstance = Effect.fn("AntigravityLocal.create")(function* ({
  instanceId,
  displayName,
  accentColor,
  environment,
  enabled,
  config,
}: {
  readonly instanceId: Parameters<typeof AntigravityDriver.create>[0]["instanceId"];
  readonly displayName: string | undefined;
  readonly accentColor?: string | undefined;
  readonly environment: Parameters<typeof AntigravityDriver.create>[0]["environment"];
  readonly enabled: boolean;
  readonly config: AntigravityLocalSettings;
}): Effect.fn.Return<ProviderInstance, ProviderDriverError, AntigravityDriverEnv | Scope.Scope> {
  const instanceScope = yield* Scope.Scope;
  const random = yield* SecureRandom.SecureRandom;
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
  const host = yield* ProviderHost.ProviderHost;
  const selfInvocation = yield* resolveSelfInvocation();
  const installation = yield* AntigravityInstallation.AntigravityInstallation;
  const loggers = yield* ProviderEventLoggers.ProviderEventLoggers;
  const modelCatalog = yield* ModelCatalog.ModelCatalog;
  const currentCatalog = modelCatalog.current(DRIVER);
  const continuationRequests = yield* ProviderContinuationRequests.ProviderContinuationRequests;
  const makeNativeLogger = yield* makeAcpNativeLoggerFactory();
  const platform = yield* HostProcess.Platform;
  const homeDirectory = yield* HostProcess.HomeDirectory;
  const processEnvironment = yield* mergeProviderInstanceEnvironment(environment);
  const userHome = resolveAntigravityUserHome(platform, processEnvironment, homeDirectory);
  const geminiHome =
    processEnvironment.GEMINI_HOME && processEnvironment.GEMINI_HOME.trim().length > 0
      ? processEnvironment.GEMINI_HOME.trim()
      : path.join(userHome, ".gemini");
  const { setupMode: _setupMode, ...upstreamConfig } = config;
  const settings = { ...upstreamConfig, enabled };
  const localAuthRef = yield* Ref.make<LocalAuthState>(SIGNED_OUT);
  const initialCatalog = yield* makeInitialCatalogLatch(instanceScope);
  let onAuthRequired: Effect.Effect<void> = Effect.void;
  let triggerInitialCatalog: Effect.Effect<void> = Effect.void;

  const continuationIdentity = defaultProviderContinuationIdentity({
    driverKind: DRIVER,
    instanceId,
  });
  const stampIdentity = withInstanceIdentity({
    instanceId,
    driverKind: DRIVER,
    displayName,
    accentColor,
    continuationGroupKey: continuationIdentity.continuationKey,
  });

  const resolveExecutable = Effect.fn("AntigravityLocal.resolveExecutable")(function* () {
    const custom = expandHomePath(settings.binaryPath?.trim() ?? "", homeDirectory);
    const command = custom || "agy";
    const resolved = yield* resolveCommandPath(command, { env: processEnvironment }).pipe(
      Effect.provideService(HostProcess.Platform, platform),
      Effect.provideService(FileSystem.FileSystem, fileSystem),
      Effect.provideService(Path.Path, path),
    );
    if (resolved !== null) {
      return path.resolve(resolved);
    }
    return yield* new ProviderSetupError({
      instanceId,
      operation: "resolve",
      detail: custom
        ? "The custom agy executable is missing or not executable."
        : "The agy CLI is not installed or was not found on PATH.",
    });
  });

  const runtimeIncompatibility = Effect.fn("AntigravityLocal.runtimeIncompatibility")(function* (
    executablePath: string,
    version: string | null | undefined,
  ) {
    if (!version) return;
    const advisory = yield* installation.compatibility(version);
    const action = `Update the agy CLI at ${executablePath}`;
    const refused = brokenRuntimeError({
      instanceId,
      name: "Antigravity",
      version,
      advisory,
      action,
    });
    if (refused) return refused;
    if (!antigravityServesT3Code(version)) {
      return new ProviderSetupError({
        instanceId,
        operation: "runtime",
        detail: `Antigravity ${version} only serves allowlisted editors, not tern. ${action} to ${OPEN_MODEL_ACCESS_RELEASE.join(".")} or newer, then retry.`,
      });
    }
  });

  const makeRuntime = Effect.fn("AntigravityLocal.makeRuntime")(function* (
    input: AntigravityAdapterV2RuntimeInput,
  ): Effect.fn.Return<
    AcpSessionRuntime.AcpSessionRuntime["Service"],
    AcpErrors.AcpError | ProviderSetupError,
    Scope.Scope
  > {
    const { processEnvironment: threadEnvironment, ...runtimeInput } = input;
    const executablePath = yield* resolveExecutable();
    const baseEnv =
      threadEnvironment === undefined
        ? processEnvironment
        : { ...processEnvironment, ...threadEnvironment };
    const runtime = yield* makeAntigravityAcpRuntime({
      ...runtimeInput,
      authMethod: "oauth-personal",
      childProcessSpawner: spawner,
      spawn: {
        command: executablePath,
        args: ["acp"],
        cwd: runtimeInput.cwd,
        env: localAgyEnvironment(baseEnv),
        extendEnv: false,
      },
    }).pipe(Effect.provideService(SecureRandom.SecureRandom, random));
    return {
      ...runtime,
      setMode: (modeId: string) =>
        runtime.getModeState.pipe(
          Effect.flatMap((modeState) => runtime.setMode(antigravitySessionMode(modeId, modeState))),
        ),
      start: () =>
        runtime.start().pipe(
          Effect.tapError((cause): Effect.Effect<void> =>
            isAntigravitySignInRequiredError(cause)
              ? Ref.set(localAuthRef, SIGNED_OUT).pipe(
                  Effect.andThen(initialCatalog.reset),
                  Effect.andThen(Effect.suspend(() => onAuthRequired)),
                )
              : Effect.void,
          ),
        ),
    };
  });

  const makeDisposableRuntime = Effect.fn("AntigravityLocal.makeDisposableRuntime")(function* () {
    const cwd = yield* fileSystem
      .makeTempDirectoryScoped({ prefix: "tern-agy-local-" })
      .pipe(
        Effect.mapError(
          () =>
            new ProviderSetupError({
              instanceId,
              operation: "start",
              detail: "Could not create a temporary workspace for agy.",
            }),
        ),
      );
    return yield* makeRuntime({ cwd, mcpServers: [] });
  });

  const stampLocalSnapshot = (draft: ServerProviderDraft): Effect.Effect<ServerProvider> =>
    Effect.gen(function* () {
      const catalog = yield* currentCatalog;
      const localAuth = yield* Ref.get(localAuthRef);
      const base = stampIdentity(ModelCatalog.applyModelCatalog(draft, catalog));
      if (!base.enabled || !base.installed) {
        return {
          ...base,
          setup: { canAuthenticate: false, canInstall: false },
        };
      }
      if (localAuth.authenticated) {
        const { message: _ignored, ...rest } = base;
        return {
          ...rest,
          status: base.status === "error" ? "error" : "ready",
          ...(base.status === "error" && base.message ? { message: base.message } : {}),
          auth: {
            status: "authenticated",
            type: "oauth-personal",
            label: localAuth.label ?? "Google account",
            ...(localAuth.email ? { email: localAuth.email } : {}),
            canLogout: false,
          },
          setup: { canAuthenticate: false, canInstall: false },
        };
      }
      return {
        ...base,
        status: base.status === "error" ? "error" : "warning",
        message:
          base.status === "error" && base.message
            ? base.message
            : "Run `agy acp --login` in a terminal, then refresh.",
        auth: {
          status: "unauthenticated",
          type: "oauth-personal",
          label: "Google account",
        },
        setup: { canAuthenticate: false, canInstall: false },
      };
    });

  const readAuth = readLocalAgyAuth({
    userHome,
    environment: processEnvironment,
    platform,
  }).pipe(
    Effect.provideService(ChildProcessSpawner.ChildProcessSpawner, spawner),
    Effect.provideService(FileSystem.FileSystem, fileSystem),
    Effect.provideService(Path.Path, path),
  );

  const probe = Effect.gen(function* () {
    yield* modelCatalog.refreshInBackground;
    const executablePath = yield* resolveExecutable();
    const version = yield* readLocalAgyVersion(executablePath, processEnvironment).pipe(
      Effect.provideService(ChildProcessSpawner.ChildProcessSpawner, spawner),
    );
    if (version) {
      const refused = yield* runtimeIncompatibility(executablePath, version);
      if (refused) {
        return yield* new AntigravityProbeIncompatibility({ version, detail: refused.detail });
      }
    }
    const auth = yield* readAuth;
    yield* Ref.set(localAuthRef, auth);
    if (auth.authenticated) {
      yield* Effect.suspend(() => triggerInitialCatalog);
    } else {
      yield* initialCatalog.reset;
    }
    return {
      protocolVersion: 1,
      agentCapabilities: {
        loadSession: true,
        promptCapabilities: { image: true, audio: true, embeddedContext: true },
        sessionCapabilities: { list: {}, resume: {} },
      },
      authMethods: [],
      agentInfo: {
        name: "antigravity-acp",
        title: "Google Antigravity",
        version: version ?? "unknown",
      },
    };
  });

  const provider = yield* makeAntigravityProvider(settings, {
    environment: processEnvironment,
    stampIdentity: stampLocalSnapshot,
    probe,
    auth: { type: "oauth-personal", label: "Google account" },
    supportsTextGeneration: isAntigravityTextGenerationAvailable(geminiHome).pipe(
      Effect.provideService(FileSystem.FileSystem, fileSystem),
      Effect.provideService(Path.Path, path),
      Effect.orElseSucceed(() => false),
    ),
  }).pipe(
    Effect.mapError(
      (cause) =>
        new ProviderDriverError({
          driver: DRIVER,
          instanceId,
          detail: "Could not prepare the Antigravity provider status.",
          cause,
        }),
    ),
  );
  onAuthRequired = provider.onAuthRequired;

  const publishCatalog = Effect.fn("AntigravityLocal.publishCatalog")(function* (
    started: AcpSessionRuntime.AcpSessionRuntimeStartResult,
    runtime: Pick<
      AcpSessionRuntime.AcpSessionRuntime["Service"],
      "getEvents" | "drainEvents" | "setModel"
    >,
    epoch: number,
  ) {
    const isCurrentEpoch = initialCatalog.currentEpoch.pipe(
      Effect.map((current) => current === epoch),
    );
    if (!(yield* isCurrentEpoch)) return;
    yield* provider.onSessionStarted(started);
    yield* Stream.runForEach(runtime.getEvents(), (event) => {
      if (event._tag === "EventStreamBarrier") {
        return Deferred.succeed(event.acknowledge, undefined).pipe(Effect.asVoid);
      }
      if (event._tag === "ConfigOptionsUpdated") {
        return isCurrentEpoch.pipe(
          Effect.flatMap((current) =>
            current
              ? provider.onConfigOptionsUpdated(event.configOptions, { fromCatalogProbe: true })
              : Effect.void,
          ),
        );
      }
      return event._tag === "AvailableCommandsUpdated"
        ? isCurrentEpoch.pipe(
            Effect.flatMap((current) =>
              current ? provider.onAvailableCommands(event.availableCommands) : Effect.void,
            ),
          )
        : Effect.void;
    }).pipe(Effect.forkScoped);
    const configOptions = started.sessionSetupResult.configOptions ?? [];
    const current = configOptions.find((option) => option.id === "model")?.currentValue;
    if (antigravityThinkingConfig(configOptions) !== undefined && typeof current === "string") {
      for (const model of [...antigravityModelOptions(configOptions), { value: current }]) {
        if (!(yield* isCurrentEpoch)) return;
        yield* runtime.setModel(model.value).pipe(Effect.ignore);
      }
    }
    if (yield* isCurrentEpoch) {
      yield* runtime.drainEvents;
    }
  }, Effect.scoped);

  const runRefreshModels = Effect.fn("AntigravityLocal.refreshModels")(
    function* (expectedEpoch: number | undefined) {
      const epoch = expectedEpoch ?? (yield* initialCatalog.currentEpoch);
      const auth = yield* readAuth;
      if (!auth.authenticated) {
        yield* Ref.set(localAuthRef, auth);
        yield* initialCatalog.reset;
        yield* provider.onSignedOut;
        return;
      }
      if ((yield* initialCatalog.currentEpoch) !== epoch) {
        return;
      }
      yield* Ref.set(localAuthRef, auth);
      const runtime = yield* makeDisposableRuntime();
      const started = yield* runtime.start();
      if ((yield* initialCatalog.currentEpoch) !== epoch) {
        return;
      }
      yield* publishCatalog(started, runtime, epoch);
      yield* initialCatalog.markLoaded(epoch);
    },
    Effect.scoped,
    Effect.timeoutOrElse({
      duration: "90 seconds",
      orElse: () =>
        Effect.fail(
          new ProviderDriverError({
            driver: DRIVER,
            instanceId,
            detail: "Antigravity model refresh timed out. Try again or check Google sign-in.",
          }),
        ),
    }),
    Effect.mapError((cause) =>
      cause._tag === "ProviderDriverError"
        ? cause
        : new ProviderDriverError({
            driver: DRIVER,
            instanceId,
            detail: isAntigravitySignInRequiredError(cause)
              ? "Run `agy acp --login` in a terminal, then refresh."
              : cause._tag === "ProviderSetupError"
                ? cause.detail
                : "Could not refresh Antigravity models. The previous model list is unchanged.",
            cause,
          }),
    ),
  );
  const refreshModels = () => runRefreshModels(undefined);
  triggerInitialCatalog = initialCatalog
    .trigger((epoch) => runRefreshModels(epoch))
    .pipe(Effect.asVoid);
  if ((yield* Ref.get(localAuthRef)).authenticated) {
    yield* triggerInitialCatalog;
  }

  const usageSnapshot = yield* attachAntigravityUsageLimits({
    scope: instanceScope,
    snapshot: provider.snapshot,
    refreshAccount: readAuth.pipe(Effect.tap((auth) => Ref.set(localAuthRef, auth)), Effect.asVoid),
    resolveAccount: () =>
      Ref.get(localAuthRef).pipe(Effect.map((auth) => auth.accountKey ?? null)),
    probeUsage: (account) =>
      Effect.gen(function* () {
        const executablePath = yield* resolveExecutable().pipe(
          Effect.orElseSucceed(() => null),
        );
        if (executablePath === null) {
          const checkedAt = DateTime.formatIso(yield* DateTime.now);
          return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
        }
        const { accountKey, tokenPath } = yield* Ref.get(localAuthRef);
        if (accountKey !== account) return undefined;
        return yield* probeAgyUsageLimits({
          executablePath,
          env: { ...localUsageEnvironment(processEnvironment), HOME: userHome },
          ...(tokenPath === undefined
            ? {}
            : { profile: { tokenPath, matchesAccount: matchesUsageAccount(account) } }),
        }).pipe(
          Effect.provideService(ChildProcessSpawner.ChildProcessSpawner, spawner),
          Effect.provideService(FileSystem.FileSystem, fileSystem),
          Effect.provideService(Path.Path, path),
        );
      }),
  });

  const defaultModel = currentCatalog.pipe(Effect.map((catalog) => catalog?.defaultChatModel));
  const withProcess = <A, E, R>(_stop: Effect.Effect<void>, task: Effect.Effect<A, E, R>) => task;

  const nativeLogging = (threadId: Parameters<typeof makeNativeLogger>[0]["threadId"]) =>
    makeNativeLogger({
      nativeEventLogger: loggers.native,
      provider: DRIVER,
      threadId,
    });
  // Local `agy acp` defaults `--app-data-dir` to `antigravity-cli` instead of `antigravity-acp`,
  // so route prompt-outcome watching to `<geminiHome>/antigravity-cli/conversations/<sessionId>.db`.
  const flavor = makeAntigravityAcpAdapterFlavor({
    instanceId,
    selfInvocation,
    makeRuntime,
    withProcess,
    defaultModel,
    supportsNativeGoals: usageSnapshot.getSnapshot.pipe(
      Effect.map(
        (snapshot) => snapshot.slashCommands?.some((command) => command.name === "goal") === true,
      ),
    ),
    profileDirectory: geminiHome,
    onSessionStarted: (started, cwd, session) => provider.onSessionStarted(started, cwd, session),
    onSessionEvent: (event, cwd) => {
      if (event._tag === "ConfigOptionsUpdated") {
        return provider.onConfigOptionsUpdated(event.configOptions);
      }
      return event._tag === "AvailableCommandsUpdated"
        ? provider.onAvailableCommands(event.availableCommands, cwd)
        : Effect.void;
    },
    continuationRequests,
    nativeLogging,
    random,
    fileSystem,
    path,
    host,
  });
  const orchestrationAdapter = yield* makeAcpAdapterV2({
    instanceId,
    flavor: {
      ...flavor,
      watchPromptOutcome: (sessionId: string) =>
        watchLocalAntigravityPromptOutcome(geminiHome, sessionId),
    },
    selfInvocation,
    nativeLogging,
    continuationRequests,
  });

  const textGeneration = yield* makeAntigravityTextGeneration({
    profileDirectory: geminiHome,
    defaultModel,
    withProcess,
    makeRuntime: (cwd) => makeRuntime({ cwd, mcpServers: [] }),
  });

  return {
    instanceId,
    driverKind: DRIVER,
    continuationIdentity,
    displayName,
    accentColor,
    enabled,
    snapshot: usageSnapshot,
    snapshotForCwd: (cwd) =>
      !enabled
        ? usageSnapshot.getSnapshot
        : discoverAntigravitySkills({ cwd, userHome, profileDirectory: geminiHome }).pipe(
            Effect.provideService(FileSystem.FileSystem, fileSystem),
            Effect.provideService(Path.Path, path),
            Effect.flatMap((skills) => provider.snapshotForCwd(cwd, skills)),
            Effect.mapError(
              (cause) =>
                new ProviderDriverError({
                  driver: DRIVER,
                  instanceId,
                  detail: "Could not read Antigravity workspace skills.",
                  cause,
                }),
            ),
          ),
    orchestrationAdapter,
    textGeneration,
    refreshModels,
  } satisfies ProviderInstance;
});

const createManagedAgyInstance = Effect.fn("AntigravityLocal.createManaged")(function* (
  input: Parameters<typeof AntigravityDriver.create>[0],
): Effect.fn.Return<ProviderInstance, ProviderDriverError, AntigravityDriverEnv | Scope.Scope> {
  const instance = yield* AntigravityDriver.create(input);
  if (!antigravityAuthUsesBrowser(input.config.authMethod)) {
    return instance;
  }
  const instanceScope = yield* Scope.Scope;
  const digest = yield* Digest.Digest;
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
  const host = yield* ProviderHost.ProviderHost;
  const installation = yield* AntigravityInstallation.AntigravityInstallation;
  const processEnvironment = yield* mergeProviderInstanceEnvironment(input.environment);
  const directories = yield* resolveAntigravityInstanceDirectories(
    host.paths.stateDir,
    input.instanceId,
  ).pipe(
    Effect.provideService(Digest.Digest, digest),
    Effect.provideService(Path.Path, path),
    Effect.orElseSucceed(() => null),
  );
  if (directories === null) {
    return instance;
  }
  const tokenFile = path.join(directories.profile, "antigravity-cli", "antigravity-oauth-token");
  const readManagedAuth = fileSystem.readFileString(tokenFile).pipe(
    Effect.map((raw) => parseStoredToken(raw)),
    Effect.orElseSucceed(() => null),
  );
  const usageSnapshot = yield* attachAntigravityUsageLimits({
    scope: instanceScope,
    snapshot: instance.snapshot,
    resolveAccount: () => readManagedAuth.pipe(Effect.map((auth) => auth?.accountKey ?? null)),
    probeUsage: (account) =>
      Effect.gen(function* () {
        const executable = yield* installation
          .resolve(input.config.binaryPath, processEnvironment)
          .pipe(Effect.orElseSucceed(() => null));
        if (executable === null) {
          const checkedAt = DateTime.formatIso(yield* DateTime.now);
          return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
        }
        return yield* probeAgyUsageLimits({
          executablePath: executable.executablePath,
          env: managedUsageEnvironment(processEnvironment),
          profile: {
            tokenPath: tokenFile,
            directory: directories.profile,
            matchesAccount: matchesUsageAccount(account),
          },
        }).pipe(
          Effect.provideService(ChildProcessSpawner.ChildProcessSpawner, spawner),
          Effect.provideService(FileSystem.FileSystem, fileSystem),
          Effect.provideService(Path.Path, path),
        );
      }),
  });
  return {
    ...instance,
    snapshot: usageSnapshot,
  };
});

/** Antigravity driver with `setupMode: "existing"` routed to the local `agy` CLI. */
export const AntigravityDriverWithLocalCli: ProviderDriver<
  AntigravityLocalSettings,
  AntigravityDriverEnv,
  AntigravityUsage.AntigravityUsage
> = {
  driverKind: AntigravityDriver.driverKind,
  metadata: AntigravityDriver.metadata,
  configSchema: AntigravityLocalSettings,
  defaultConfig: () => ({ ...AntigravityDriver.defaultConfig() }),
  usage: AntigravityUsage.antigravityUsageReader,
  create: (input) => {
    if (input.config.setupMode === "existing") {
      return createLocalAgyInstance(input);
    }
    const { setupMode: _setupMode, ...upstreamConfig } = input.config;
    return createManagedAgyInstance({ ...input, config: upstreamConfig });
  },
};

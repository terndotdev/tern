// The managed installer, sign-in, and private token helper share the registry's
// credentials. Prepare the launch without returning credentials or starting Codex.
import { CodexSettings, ProviderInstanceId } from "@t3tools/contracts";
import { mergeProviderInstanceEnvironment } from "@t3tools/provider-core/server/instanceEnvironment";
import { expandHomePath } from "@t3tools/provider-core/server/pathExpansion";
import * as HostProcess from "@t3tools/shared/HostProcess";
import * as Path from "effect/Path";
import * as Effect from "effect/Effect";
import * as Schema from "effect/Schema";
import * as Exit from "effect/Exit";
import * as Scope from "effect/Scope";

import { resolveCodexAppServerArgs } from "#upstream/apps/server/src/provider/CodexProvider.ts";
import { resolveCodexLaunchArgs } from "#upstream/apps/server/src/provider/codexLaunchArgs.ts";
import {
  codexHomeLaunchArgs,
  materializeCodexShadowHome,
  resolveCodexHomeLayout,
} from "#upstream/apps/server/src/provider/Drivers/CodexHomeLayout.ts";
import { makeCodexChatGptAuth } from "#upstream/apps/server/src/provider/CodexChatGptAuth.ts";
import * as CodexInstallation from "#upstream/apps/server/src/provider/CodexInstallation.ts";
import { deriveProviderInstanceConfigMap } from "#upstream/apps/server/src/provider/ProviderInstanceRegistryHydration.ts";
import * as Settings from "#upstream/apps/server/src/serverSettings.ts";

import { ProviderInstanceRegistry } from "./host.ts";
import { ErrorCode, RpcError } from "./protocol.ts";

const leases = new Map<string, Scope.Closeable>();

export const releaseManagedRuntime = (leaseId: unknown) =>
  Effect.suspend(() => {
    const scope = typeof leaseId === "string" ? leases.get(leaseId) : undefined;
    return scope === undefined ? Effect.void : Scope.close(scope, Exit.void);
  });

const codexInstance = (input: unknown) =>
  Effect.gen(function* () {
    const instanceId = yield* Schema.decodeUnknownEffect(ProviderInstanceId)(input);
    const registry = yield* ProviderInstanceRegistry.ProviderInstanceRegistry;
    const instance = yield* registry.getInstance(instanceId);
    const settings = yield* Settings.ServerSettingsService;
    const config = deriveProviderInstanceConfigMap(yield* settings.getSettings)[instanceId];
    if (instance?.driverKind !== "codex" || config?.driver !== "codex") {
      return yield* Effect.fail(new RpcError(ErrorCode.invalidParams, "No Codex instance matches the request."));
    }
    const decoded = yield* Schema.decodeUnknownEffect(CodexSettings)(config.config ?? {});
    return { instanceId, instance, config, decoded };
  });

const managedInstance = (input: unknown) =>
  Effect.gen(function* () {
    const { instanceId, instance, decoded } = yield* codexInstance(input);
    if (decoded.setupMode !== "managed" || !instance.auth?.withAccess) {
      return yield* Effect.fail(new RpcError(ErrorCode.invalidParams, "This Codex instance is not managed."));
    }

    return { instanceId, auth: instance.auth, config: decoded };
  });

// Resolve the existing installation with the same home layout and argument
// rules the provider uses for its probes. Rust starts and owns the process.
export const prepareExistingLaunch = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const { config, decoded } = yield* codexInstance(fields.instanceId);
    if (decoded.setupMode === "managed") {
      return yield* Effect.fail(new RpcError(ErrorCode.invalidParams, "This Codex instance is managed."));
    }
    const environment = yield* mergeProviderInstanceEnvironment(
      config.environment ?? [],
      yield* HostProcess.Environment,
    );
    const layout = yield* resolveCodexHomeLayout({
      ...decoded,
      homePath: decoded.homePath.trim() ? decoded.homePath : environment.CODEX_HOME ?? "",
    });
    yield* materializeCodexShadowHome(layout);
    const home = layout.effectiveHomePath;
    const command = expandHomePath(decoded.binaryPath, yield* HostProcess.HomeDirectory) || "codex";
    const args = yield* resolveCodexAppServerArgs({
      binaryPath: command,
      homePath: home,
      launchArgs: resolveCodexLaunchArgs(
        codexHomeLaunchArgs(yield* Path.Path, layout, decoded.launchArgs),
        environment,
      ),
      cwd: yield* HostProcess.WorkingDirectory,
      environment,
    });
    return { command, args, home };
  }).pipe(Effect.mapError(() => new RpcError(
    ErrorCode.failed,
    "Could not prepare the configured Codex installation. Check its provider settings.",
  )));

export const renewManagedToken = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    if (typeof fields.profileKey !== "string" || !/^[a-f0-9]{64}$/u.test(fields.profileKey)) {
      return yield* Effect.fail(new RpcError(ErrorCode.invalidParams, "Invalid managed Codex profile."));
    }
    const { instanceId, auth } = yield* managedInstance(fields.instanceId);
    const profile = yield* makeCodexChatGptAuth({ instanceId, expectedProfileKey: fields.profileKey });
    // The provider's session lock owns rotation and persistence. The reply
    // contains no credentials; Rust reads the newly persisted record.
    yield* auth.withAccess!(profile.access);
    return null;
  }).pipe(Effect.mapError(() => new RpcError(
    ErrorCode.failed,
    "Could not renew the managed ChatGPT connection. Reconnect in tern.",
  )));

const prepare = (input: unknown) =>
  Effect.gen(function* () {
    const { instanceId, auth: controller, config } = yield* managedInstance(input);
    const installation = yield* CodexInstallation.CodexInstallation;
    const auth = yield* makeCodexChatGptAuth({ instanceId });
    return yield* controller.withAccess!(
      Effect.gen(function* () {
        const executable = yield* installation.acquire();
        const profileKey = yield* auth.profileKey(yield* auth.access);
        return {
          command: executable.executablePath,
          version: executable.version,
          source: executable.source,
          profileKey,
          homePath: config.homePath,
          shadowHomePath: config.shadowHomePath,
        };
      }),
    );
  });

export const prepareManagedLaunch = (fields: Record<string, unknown>) =>
  Effect.gen(function* () {
    const leaseId = fields.leaseId;
    if (typeof leaseId !== "string" || !/^codex-[1-9][0-9]*$/u.test(leaseId) || leases.has(leaseId)) {
      return yield* Effect.fail(new RpcError(ErrorCode.invalidParams, "Invalid managed Codex lease."));
    }
    const scope = yield* Scope.make();
    leases.set(leaseId, scope);
    return yield* Effect.acquireUseRelease(
      Scope.addFinalizer(scope, Effect.sync(() => {
        if (leases.get(leaseId) === scope) leases.delete(leaseId);
      })),
      () => prepare(fields.instanceId).pipe(
        Effect.provideService(Scope.Scope, scope),
        Effect.flatMap((result) =>
          leases.get(leaseId) === scope
            ? Effect.succeed(result)
            : Effect.fail(new RpcError(ErrorCode.cancelled, "The managed Codex lease ended.")),
        ),
      ),
      (_, exit) => Exit.isFailure(exit) ? Scope.close(scope, Exit.void) : Effect.void,
    );
  }).pipe(Effect.mapError(() => new RpcError(
    ErrorCode.failed,
    "Managed Codex could not start. Check the installed version and ChatGPT sign-in in provider settings.",
  )));

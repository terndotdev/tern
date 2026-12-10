// Keep the upstream provider setup wire and compatibility policy while Rust
// owns the downloaded files, installation state and process leases.
import { resolve as resolvePath } from "node:path";
import { ProviderDriverKind, type ProviderInstallState } from "@t3tools/contracts";
import { compareSemverVersions } from "@t3tools/shared/semver";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Stream from "effect/Stream";

import {
  CodexInstallation,
  CodexInstallationError,
  type CodexExecutable,
} from "#upstream/apps/server/src/provider/CodexInstallation.ts";
import * as ModelManifest from "#upstream/apps/server/src/provider/ModelManifest.ts";
import type { AskServer } from "./host.ts";
import { RpcError } from "./protocol.ts";

interface Offer {
  readonly version: string;
  readonly totalBytes: number | null;
}

interface View {
  readonly state: ProviderInstallState;
  readonly offers: ReadonlyArray<Offer>;
}

const driver = ProviderDriverKind.make("codex");
const running = (state: ProviderInstallState) =>
  state.phase === "downloading" || state.phase === "extracting" || state.phase === "verifying";

export const nativeCodexInstallationLayer = (baseDir: string, ask: AskServer) =>
  Layer.effect(
    CodexInstallation,
    Effect.gen(function* () {
      const manifest = yield* ModelManifest.ModelManifest;
      let nextLease = 0;
      const rpc = <A>(operation: string, params: unknown = {}) =>
        Effect.tryPromise({
          try: (signal) => ask(`codex.install.${operation}`, params, signal) as Promise<A>,
          catch: (cause) => new CodexInstallationError({
            operation,
            detail: cause instanceof RpcError ? cause.message : "Could not reach the managed Codex installer.",
          }),
        });
      const local = rpc<CodexExecutable | null>("local");
      const managed = rpc<CodexExecutable | null>("managed");
      const compatibility = (version: string) =>
        manifest.current.pipe(Effect.map((current) =>
          ModelManifest.providerCompatibility(current, driver, version)));
      const isSupported = (current: ModelManifest.ModelManifestData, version: string) =>
        ModelManifest.providerCompatibility(current, driver, version)?.status === "supported";
      const classify = (current: ModelManifest.ModelManifestData, executable: CodexExecutable | null) =>
        executable !== null && isSupported(current, executable.version) ? executable : null;
      const resolve = () => Effect.gen(function* () {
        const current = yield* manifest.current;
        const executable = classify(current, yield* local) ?? classify(current, yield* managed);
        if (executable !== null) return executable;
        return yield* new CodexInstallationError({
          operation: "resolve",
          detail: "Set up a supported Codex installation in provider settings.",
        });
      });
      const acquire = () => Effect.gen(function* () {
        const executable = yield* resolve();
        if (executable.source === "local") return executable;
        const scope = `codex-install-${++nextLease}`;
        return yield* Effect.acquireRelease(
          rpc<CodexExecutable>("acquire", { scope, version: executable.version }),
          () => rpc("release", { scope }).pipe(Effect.ignore),
        );
      });
      const localState = (state: ProviderInstallState, executable: CodexExecutable): ProviderInstallState => ({
        ...state,
        operationId: null,
        phase: "succeeded",
        downloadedBytes: 0,
        totalBytes: null,
        version: executable.version,
        installedVersion: executable.version,
        executablePath: executable.executablePath,
        source: "local",
        message: null,
      });
      const stateFor = (view: View) => Effect.gen(function* () {
        if (running(view.state)) return view.state;
        const current = yield* manifest.current;
        const installedLocal = classify(current, yield* local);
        if (installedLocal !== null) return localState(view.state, installedLocal);
        const installedVersion = view.state.installedVersion;
        const installedSupported = installedVersion !== null && isSupported(current, installedVersion);
        const offer = view.offers.find((entry) => isSupported(current, entry.version));
        if (
          installedVersion !== null && installedSupported &&
          (offer === undefined || compareSemverVersions(offer.version, installedVersion) <= 0)
        ) {
          return { ...view.state, version: installedVersion, totalBytes: null };
        }
        return { ...view.state, version: offer?.version ?? null, totalBytes: offer?.totalBytes ?? null };
      });
      const changes = Stream.unwrap(Effect.sync(() => {
        let previous: View | undefined;
        return Stream.fromEffectRepeat(Effect.gen(function* () {
          const view = yield* rpc<View>("state", { previous });
          previous = view;
          return yield* stateFor(view);
        }).pipe(Effect.orDie));
      }));
      return CodexInstallation.of({
        managedDirectory: resolvePath(baseDir, "tools", "codex"),
        resolve,
        acquire,
        compatibility,
        state: rpc<View>("state").pipe(Effect.flatMap(stateFor), Effect.orDie),
        changes,
        checkForUpdate: Effect.gen(function* () {
          const current = yield* manifest.current;
          if (classify(current, yield* local) === null) yield* rpc("lookup");
        }).pipe(Effect.ignore),
        start: Effect.gen(function* () {
          const view = yield* rpc<View>("state");
          if (running(view.state)) return view.state;
          const current = yield* manifest.current;
          const existing = classify(current, yield* local);
          if (existing !== null) return localState(view.state, existing);
          const offer = view.offers.find((entry) => isSupported(current, entry.version));
          if (offer === undefined) {
            return yield* new CodexInstallationError({
              operation: "start",
              detail: "No supported managed Codex release is available.",
            });
          }
          const installed = view.state.installedVersion;
          return yield* rpc<ProviderInstallState>("start", {
            version: offer.version,
            verifiedVersion: installed !== null && isSupported(current, installed) ? installed : null,
          });
        }),
        cancel: (operationId) => rpc<ProviderInstallState>("cancel", { operationId }),
        remove: (protectedPaths = []) => rpc("remove", { protectedPaths }).pipe(Effect.asVoid),
      });
    }),
  );

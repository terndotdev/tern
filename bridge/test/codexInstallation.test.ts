import assert from "node:assert/strict";
import { test } from "node:test";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Stream from "effect/Stream";

import { CodexInstallation } from "#upstream/apps/server/src/provider/CodexInstallation.ts";
import { BUNDLED_MODEL_MANIFEST, ModelManifest } from "#upstream/apps/server/src/provider/ModelManifest.ts";
import { nativeCodexInstallationLayer } from "../src/codexInstallation.ts";
import type { AskServer } from "../src/host.ts";

const current = Effect.succeed({
  ...BUNDLED_MODEL_MANIFEST,
  compatibility: [{
    driver: "codex",
    t3CodeRange: ">=0.0.0",
    ranges: [
      { range: ">=0.200.0", status: "broken" as const },
      { range: ">=0.156.0", status: "supported" as const },
    ],
  }],
});
const policy = Layer.succeed(ModelManifest, {
  current,
  refresh: current,
  forceRefresh: current,
  refreshOnDemand: current,
  refreshInBackground: Effect.void,
});

const slice = {
  driver: "codex",
  operationId: null,
  phase: "idle",
  downloadedBytes: 0,
  totalBytes: null,
  version: "0.200.0",
  installedVersion: null,
  executablePath: null,
  source: null,
  canRemove: false,
  message: null,
};
const offers = [
  { version: "0.200.0", totalBytes: null },
  { version: "0.166.0", totalBytes: 100 },
];

const run = <A>(program: Effect.Effect<A, unknown, CodexInstallation>, ask: AskServer) =>
  Effect.runPromise(program.pipe(
    Effect.provide(nativeCodexInstallationLayer("/fixture", ask).pipe(Layer.provide(policy))),
  ));

test("managed installation offers only releases supported by the provider policy", async () => {
  const start = await run(Effect.gen(function* () {
    const installation = yield* CodexInstallation;
    assert.equal((yield* installation.state).version, "0.166.0");
    return yield* installation.start;
  }), async (method, input) => {
    switch (method) {
      case "codex.install.state":
        return { state: slice, offers };
      case "codex.install.local":
        return null;
      case "codex.install.start":
        assert.deepEqual(input, { version: "0.166.0", verifiedVersion: null });
        return { ...slice, phase: "downloading", version: "0.166.0" };
      default:
        throw new Error("unexpected fixture request");
    }
  });
  assert.equal(start.phase, "downloading");
});

test("the native lease is released by the provider scope", async () => {
  const receipt: string[] = [];
  const managed = {
    executablePath: "/fixture/tools/codex/0.166.0/bin/codex",
    source: "managed",
    version: "0.166.0",
    managedVersionDirectory: "/fixture/tools/codex/0.166.0",
  };
  await run(Effect.scoped(Effect.gen(function* () {
    const installation = yield* CodexInstallation;
    assert.deepEqual(yield* installation.acquire(), managed);
    assert.equal(receipt.length, 1);
  })), async (method, raw) => {
    switch (method) {
      case "codex.install.local":
        return null;
      case "codex.install.managed":
        return managed;
      case "codex.install.acquire":
        receipt.push(String((raw as { scope: unknown }).scope));
        return managed;
      case "codex.install.release":
        receipt.push(String((raw as { scope: unknown }).scope));
        return null;
      default:
        throw new Error("unexpected fixture request");
    }
  });
  assert.deepEqual(receipt, ["codex-install-1", "codex-install-1"]);
});

test("each state subscription carries the previous Rust view to its next request", async () => {
  const first = { state: slice, offers };
  const next = { state: { ...slice, phase: "downloading", version: "0.166.0" }, offers };
  const states = await run(Effect.gen(function* () {
    const installation = yield* CodexInstallation;
    return yield* installation.changes.pipe(Stream.take(2), Stream.runCollect);
  }), async (method, input) => {
    if (method === "codex.install.local") return null;
    assert.equal(method, "codex.install.state");
    const previous = (input as { previous?: unknown }).previous;
    if (previous === undefined) return first;
    assert.deepEqual(previous, first);
    return next;
  });
  assert.deepEqual(states.map((state) => state.phase), ["idle", "downloading"]);
});

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import * as Effect from "effect/Effect";
import * as AcpErrors from "effect-acp/errors";

import {
  authRequired,
  capturedRuntime,
  checkVersion,
  defaultModel,
  type ManagedSpawner,
  prepareSpawn,
  registerAntigravityHooks,
  release,
  sessionEvent,
  sessionStarted,
} from "../src/antigravitySessions.ts";
import { RpcError } from "../src/protocol.ts";

/**
 * A managed driver as upstream's builds its runtime: the sign-in gate holds each process, and
 * `start` refuses Antigravity 1.0.0 and taps a sign-in error.
 */
const managedDriver = (heard: Array<string>) => {
  const stops: Array<Effect.Effect<void>> = [];
  const managed: ManagedSpawner = {
    withProcess: (stop, task) =>
      Effect.gen(function* () {
        stops.push(stop);
        yield* Effect.addFinalizer(() => Effect.sync(() => heard.push("gate released")));
        return yield* task;
      }),
    makeRuntime: (input) =>
      Effect.sync(() => {
        const fields = input as unknown as Record<string, unknown>;
        heard.push(`runtime in ${String(fields.cwd)} with ${JSON.stringify(fields.processEnvironment)}`);
        const runtime = capturedRuntime({
          ...fields,
          spawn: { command: "/agy", args: ["acp"], env: { GEMINI_HOME: "/profile", EMPTY: undefined } },
          authMethod: "oauth-personal",
        })!;
        return {
          start: () =>
            runtime.initialize().pipe(
              Effect.flatMap((initialize) =>
                (initialize as { agentInfo?: { version?: string } }).agentInfo?.version === "1.0.0"
                  ? Effect.fail(new AcpErrors.AcpTransportError({ detail: "Antigravity 1.0.0 is too old.", cause: undefined }))
                  : runtime.start(),
              ),
              Effect.tapError((error) =>
                error._tag === "AcpRequestError" && error.code === -32000
                  ? Effect.sync(() => heard.push("auth required"))
                  : Effect.void,
              ),
            ),
        };
      }),
    profileDirectory: "/profile",
  };
  return { managed, stops };
};

const withInstance = <A, E>(
  instanceId: string,
  hooks: Parameters<typeof registerAntigravityHooks>[1],
  body: Effect.Effect<A, E>,
) =>
  Effect.runPromise(
    Effect.scoped(registerAntigravityHooks(instanceId, hooks).pipe(Effect.andThen(body))),
  );

const failureOf = (effect: Effect.Effect<unknown, unknown>) =>
  Effect.flip(effect).pipe(Effect.map((error) => (error as RpcError).message));

describe("antigravity.prepareSpawn", () => {
  it("prepares the managed driver's spawn under a lease the gate holds until release", async () => {
    const heard: Array<string> = [];
    const { managed, stops } = managedDriver(heard);
    await withInstance(
      "agy",
      { defaultModel: Effect.succeed(undefined), managed },
      Effect.gen(function* () {
        const prepared = yield* prepareSpawn(
          { instanceId: "agy", leaseId: "lease-1", cwd: "/work", threadEnv: { TOKEN: "t" } },
          () => Effect.void,
        );
        assert.deepEqual(prepared, {
          command: "/agy",
          args: ["acp"],
          env: { GEMINI_HOME: "/profile" },
          profileDirectory: "/profile",
          authMethod: "oauth-personal",
        });
        assert.deepEqual(heard, ['runtime in /work with {"TOKEN":"t"}']);
        assert.equal(
          yield* failureOf(prepareSpawn({ instanceId: "agy", leaseId: "lease-1", cwd: "/work" }, () => Effect.void)),
          "the Antigravity lease lease-1 is taken",
        );
        yield* release({ leaseId: "lease-1" });
        assert.deepEqual(heard.slice(1), ["gate released"]);
        assert.equal(stops.length, 1);
      }),
    );
  });

  it("asks tern-server to stop the agent when the gate stops it, and ends the lease", async () => {
    const heard: Array<string> = [];
    const { managed, stops } = managedDriver(heard);
    await withInstance(
      "agy",
      { defaultModel: Effect.succeed(undefined), managed },
      Effect.gen(function* () {
        yield* prepareSpawn({ instanceId: "agy", leaseId: "lease-2", cwd: "/work" }, (leaseId) =>
          Effect.sync(() => heard.push(`stop ${leaseId}`)),
        );
        yield* stops[0]!;
        assert.deepEqual(heard.slice(1), ["stop lease-2", "gate released"]);
        assert.equal(
          yield* failureOf(checkVersion({ leaseId: "lease-2", version: "1.5.0" })),
          "no Antigravity lease lease-2",
        );
      }),
    );
  });

  it("ends a lease released while it was prepared, and fails for an instance with no managed spawn", async () => {
    const heard: Array<string> = [];
    const { managed } = managedDriver(heard);
    const slow: ManagedSpawner = {
      ...managed,
      makeRuntime: (input) =>
        Effect.gen(function* () {
          yield* release({ leaseId: "lease-3" });
          return yield* managed.makeRuntime(input);
        }),
    };
    await withInstance(
      "agy",
      { defaultModel: Effect.succeed(undefined), managed: slow },
      Effect.gen(function* () {
        assert.equal(
          yield* failureOf(prepareSpawn({ instanceId: "agy", leaseId: "lease-3", cwd: "/work" }, () => Effect.void)),
          "the Antigravity lease ended while it was prepared",
        );
        assert.deepEqual(heard.slice(1), ["gate released"]);
        assert.equal(
          yield* failureOf(prepareSpawn({ instanceId: "other", leaseId: "lease-4", cwd: "/work" }, () => Effect.void)),
          "no managed Antigravity instance other",
        );
      }),
    );
  });

  it("ends the lease of a spawn tern-server stopped asking for", async () => {
    const heard: Array<string> = [];
    const { managed } = managedDriver(heard);
    const stuck: ManagedSpawner = {
      ...managed,
      makeRuntime: (input) =>
        Effect.sync(() => heard.push("preparing")).pipe(
          Effect.andThen(Effect.never),
          Effect.andThen(managed.makeRuntime(input)),
        ),
    };
    await withInstance(
      "agy",
      { defaultModel: Effect.succeed(undefined), managed: stuck },
      Effect.gen(function* () {
        const exit = yield* prepareSpawn({ instanceId: "agy", leaseId: "lease-6", cwd: "/work" }, () => Effect.void).pipe(
          Effect.timeout("20 millis"),
          Effect.exit,
        );
        assert.equal(exit._tag, "Failure");
        assert.deepEqual(heard, ["preparing", "gate released"]);
        assert.equal(
          yield* failureOf(checkVersion({ leaseId: "lease-6" })),
          "no Antigravity lease lease-6",
        );
      }),
    );
  });
});

describe("antigravity.checkVersion and antigravity.authRequired", () => {
  it("runs the driver's start on the version the agent reported, and on a sign-in it needed", async () => {
    const heard: Array<string> = [];
    const { managed } = managedDriver(heard);
    await withInstance(
      "agy",
      { defaultModel: Effect.succeed(undefined), managed },
      Effect.gen(function* () {
        yield* prepareSpawn({ instanceId: "agy", leaseId: "lease-5", cwd: "/work" }, () => Effect.void);
        assert.equal(
          yield* failureOf(checkVersion({ leaseId: "lease-5", version: "1.0.0" })),
          "Antigravity 1.0.0 is too old.",
        );
        assert.equal(yield* checkVersion({ leaseId: "lease-5", version: "1.5.0" }), null);
        assert.equal(yield* checkVersion({ leaseId: "lease-5" }), null);
        yield* authRequired({ instanceId: "agy", leaseId: "lease-5" });
        assert.deepEqual(heard.slice(1), ["auth required"]);
        yield* release({ leaseId: "lease-5" });
      }),
    );
  });

  it("tells the existing mode's registry a sign-in is needed", async () => {
    const heard: Array<string> = [];
    await withInstance(
      "local",
      {
        defaultModel: Effect.succeed(undefined),
        onAuthRequired: Effect.sync(() => heard.push("signed out")),
      },
      authRequired({ instanceId: "local" }),
    );
    assert.deepEqual(heard, ["signed out"]);
  });
});

describe("what a session tells the registry", () => {
  it("reaches the instance's hooks while the instance lasts", async () => {
    const heard: Array<string> = [];
    const hooks = {
      onSessionStarted: (started: unknown, cwd: string, session?: { readonly resumed: boolean }) =>
        Effect.sync(() => heard.push(`started ${JSON.stringify(started)} in ${cwd}, resumed ${session?.resumed}`)),
      onSessionEvent: (event: { readonly _tag: string }, cwd: string) =>
        Effect.sync(() => heard.push(`${event._tag} in ${cwd}`)),
      defaultModel: Effect.succeed("gemini-3-pro"),
    } as unknown as Parameters<typeof registerAntigravityHooks>[1];
    await withInstance(
      "agy",
      hooks,
      Effect.gen(function* () {
        yield* sessionStarted({ instanceId: "agy", started: { sessionId: "s1" }, cwd: "/work", resumed: true });
        yield* sessionEvent({
          instanceId: "agy",
          event: { _tag: "AvailableCommandsUpdated", availableCommands: [] },
          cwd: "/work",
        });
        assert.deepEqual(yield* defaultModel({ instanceId: "agy" }), { model: "gemini-3-pro" });
      }),
    );
    assert.deepEqual(heard, ['started {"sessionId":"s1"} in /work, resumed true', "AvailableCommandsUpdated in /work"]);
    // The instance closed, so nothing hears its sessions.
    await Effect.runPromise(sessionStarted({ instanceId: "agy", started: {}, cwd: "/work", resumed: false }));
    assert.deepEqual(await Effect.runPromise(defaultModel({ instanceId: "agy" })), {});
    assert.equal(heard.length, 2);
  });
});

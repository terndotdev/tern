import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";

import * as NodeServices from "@effect/platform-node/NodeServices";
import { ProviderDriverKind, ProviderInstanceId, type ServerProvider } from "@t3tools/contracts";
import type { ManagedServerProvider } from "@t3tools/provider-core/server/snapshot";
import * as Effect from "effect/Effect";
import * as PubSub from "effect/PubSub";
import * as Ref from "effect/Ref";
import * as Scope from "effect/Scope";
import * as Stream from "effect/Stream";

import {
  attachAntigravityUsageLimits,
  parseAgyUsageOutput,
  probeAgyUsageLimits,
} from "../src/antigravityUsageLimits.ts";

const CHECKED_AT = "2026-12-07T00:00:00.000Z";

describe("parseAgyUsageOutput", () => {
  it("maps headless JSONOutput command.data model-group buckets into ordered windows", () => {
    const payload = JSON.stringify({
      conversation_id: "",
      status: "SUCCESS",
      response: "Models & Quota",
      duration_seconds: 0.2,
      num_turns: 0,
      command: {
        name: "usage",
        data: {
          description: "Account quotas",
          groups: [
            {
              name: "Gemini Pro",
              buckets: [
                {
                  id: "gemini_pro_weekly",
                  name: "Weekly limit",
                  window: "7 days",
                  remaining_fraction: 0.18,
                  reset_time: "2026-12-11T03:00:00Z",
                },
                {
                  id: "gemini_pro_5h",
                  name: "5-hour limit",
                  window: "5 hours",
                  remaining_fraction: 0.52,
                  reset_time: "2026-12-07T02:45:00Z",
                },
              ],
            },
            {
              name: "Gemini Flash",
              buckets: [
                {
                  id: "gemini_flash_5h",
                  name: "5-hour",
                  window: "5h",
                  remaining_fraction: 0.85,
                  reset_time: "2026-12-07T04:10:00Z",
                },
                {
                  id: "gemini_flash_disabled",
                  name: "Disabled bucket",
                  window: "5h",
                  disabled: true,
                  remaining_fraction: 0.1,
                },
                {
                  id: "gemini_flash_count_only",
                  name: "Credits only",
                  remaining_amount: 500,
                },
              ],
            },
          ],
        },
      },
    });

    const limits = parseAgyUsageOutput(payload, CHECKED_AT);
    assert.equal(limits.checkedAt, CHECKED_AT);
    assert.equal(limits.unavailable, undefined);
    assert.deepEqual(limits.windows, [
      {
        id: "gemini_flash_5h",
        kind: "session",
        label: "Session · Gemini Flash",
        usedPercent: 15,
        resetsAt: "2026-12-07T04:10:00.000Z",
        windowDurationMins: 300,
      },
      {
        id: "gemini_pro_5h",
        kind: "session",
        label: "Session · Gemini Pro",
        usedPercent: 48,
        resetsAt: "2026-12-07T02:45:00.000Z",
        windowDurationMins: 300,
      },
      {
        id: "gemini_pro_weekly",
        kind: "weekly",
        label: "Weekly · Gemini Pro",
        usedPercent: 82,
        resetsAt: "2026-12-11T03:00:00.000Z",
        windowDurationMins: 10080,
      },
    ]);
  });

  it("handles bare quotaJSON, 0 remaining fraction (100% used), generic groups, and non-standard windows", () => {
    const payload = JSON.stringify({
      groups: [
        {
          name: "Quota",
          buckets: [
            {
              name: "5-hour",
              window: "5-hour",
              remaining_fraction: 0,
              reset_time: "2026-12-07T05:00:00Z",
            },
          ],
        },
        {
          name: "Models",
          buckets: [
            {
              id: "claude_3p_daily",
              name: "Claude & GPT",
              window: "Daily",
              remaining_fraction: 1,
              reset_time: "1970-01-01T00:00:00Z",
            },
          ],
        },
      ],
    });

    const limits = parseAgyUsageOutput(payload, CHECKED_AT);
    assert.equal(limits.unavailable, undefined);
    assert.deepEqual(limits.windows, [
      {
        id: "quota_5_hour_5_hour",
        kind: "session",
        label: "Session",
        usedPercent: 100,
        resetsAt: "2026-12-07T05:00:00.000Z",
        windowDurationMins: 300,
      },
      {
        id: "claude_3p_daily",
        kind: "other",
        label: "Daily · Claude & GPT",
        usedPercent: 0,
      },
    ]);
  });

  it("returns unsupported when quota JSON has no active fraction buckets", () => {
    const payload = JSON.stringify({
      status: "SUCCESS",
      command: { name: "usage", data: { groups: [] } },
    });
    const limits = parseAgyUsageOutput(payload, CHECKED_AT);
    assert.deepEqual(limits.windows, []);
    assert.deepEqual(limits.unavailable, { reason: "unsupported" });
  });

  for (const claudeGroupName of ["Claude models", "Claude and GPT models"]) {
    it(`shows ${claudeGroupName} as Claude and keeps its limits separate from Gemini`, () => {
      const fiveHour = { name: "Five Hour Limit Remaining", window: "5h" };
      const weekly = { name: "Weekly Limit Remaining", window: "weekly" };
      const payload = JSON.stringify({
        groups: [
          {
            name: "Gemini Models",
            buckets: [
              { ...fiveHour, id: "gemini-5h", remaining_fraction: 0.00611 },
              { ...weekly, id: "gemini-weekly", remaining_fraction: 0.35102 },
            ],
          },
          {
            name: claudeGroupName,
            buckets: [
              { ...fiveHour, id: "3p-5h", remaining_fraction: 0.00001 },
              { ...weekly, id: "3p-weekly", remaining_fraction: 0 },
            ],
          },
        ],
      });

      const windows = parseAgyUsageOutput(payload, CHECKED_AT).windows;
      assert.deepEqual(
        windows.map(({ id, label, usedPercent }) => [id, label, usedPercent]),
        [
          ["3p-5h", "Session · Claude", 99.99],
          ["gemini-5h", "Session · Gemini", 99.39],
          ["3p-weekly", "Weekly · Claude", 100],
          ["gemini-weekly", "Weekly · Gemini", 64.9],
        ],
      );
    });
  }

  it("returns probeFailed without leaking error text on ERROR status or malformed JSON", () => {
    const errorPayload = JSON.stringify({
      status: "ERROR",
      error: "Bearer ya29.secret-token-should-never-leak",
    });
    const errored = parseAgyUsageOutput(errorPayload, CHECKED_AT);
    assert.deepEqual(errored.unavailable, { reason: "probeFailed" });

    const invalid = parseAgyUsageOutput("not json", CHECKED_AT);
    assert.deepEqual(invalid.unavailable, { reason: "probeFailed" });
  });
});

function makeFakeAgy(dir: string, scriptBody: string): string {
  const bin = path.join(dir, "agy");
  fs.writeFileSync(bin, `#!/bin/sh\n${scriptBody}\n`, { mode: 0o755 });
  return bin;
}

describe("probeAgyUsageLimits", () => {
  it("invokes `<agy> usage --json` and parses stdout", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-usage-test-"));
    try {
      const bin = makeFakeAgy(
        dir,
        `if [ "$1" = "usage" ] && [ "$2" = "--json" ]; then
  printf '%s' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Pro","buckets":[{"id":"pro_5h","name":"5-hour","window":"5h","remaining_fraction":0.25,"reset_time":"2026-12-07T03:00:00Z"}]}]}}}'
  exit 0
fi
exit 2`,
      );
      const limits = await Effect.runPromise(
        probeAgyUsageLimits({ executablePath: bin, env: { PATH: "/usr/bin:/bin" } }).pipe(
          Effect.provide(NodeServices.layer),
        ),
      );
      assert.equal(limits.unavailable, undefined);
      assert.equal(limits.windows.length, 1);
      assert.equal(limits.windows[0]?.label, "Session · Gemini Pro");
      assert.equal(limits.windows[0]?.usedPercent, 75);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("uses an isolated home for a provider's file login and cleans it up", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-usage-profile-"));
    try {
      const tokenPath = path.join(dir, "profile-token");
      const homeRecord = path.join(dir, "used-home");
      fs.writeFileSync(tokenPath, "fake-profile-token", { mode: 0o600 });
      const bin = makeFakeAgy(
        dir,
        `test "$HOME" = "$USERPROFILE" || exit 2
test "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = true || exit 2
token="$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
test "$(cat "$token")" = fake-profile-token || exit 2
printf '%s' "$HOME" > "$HOME_RECORD"
printf '%s' '{"groups":[{"name":"Gemini","buckets":[{"id":"gemini-5h","remaining_fraction":0.25}]}]}'`,
      );
      const probe = (expected: string) =>
        Effect.runPromise(
          probeAgyUsageLimits({
            executablePath: bin,
            env: { PATH: "/usr/bin:/bin", HOME: dir, HOME_RECORD: homeRecord },
            profile: {
              tokenPath,
              directory: dir,
              matchesAccount: (token) => Buffer.from(token).toString("utf8") === expected,
            },
          }).pipe(Effect.provide(NodeServices.layer)),
        );
      const mismatched = await probe("another-account");
      assert.equal(mismatched.unavailable?.reason, "probeFailed");
      assert.equal(fs.existsSync(homeRecord), false);
      const limits = await probe("fake-profile-token");
      assert.equal(limits.windows[0]?.usedPercent, 75);
      const usedHome = fs.readFileSync(homeRecord, "utf8");
      assert.equal(path.dirname(usedHome), dir);
      assert.equal(fs.existsSync(usedHome), false);
      assert.equal(fs.readFileSync(tokenPath, "utf8"), "fake-profile-token");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("treats an older CLI as unsupported and keeps other failures generic", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-usage-err-"));
    try {
      const unsupportedBin = makeFakeAgy(dir, `echo 'Error: unexpected argument "usage".' >&2; exit 1`);
      const unsupported = await Effect.runPromise(
        probeAgyUsageLimits({
          executablePath: unsupportedBin,
          env: { PATH: "/usr/bin:/bin" },
        }).pipe(Effect.provide(NodeServices.layer)),
      );
      assert.deepEqual(unsupported.unavailable, { reason: "unsupported" });

      const failedBin = makeFakeAgy(dir, `echo "Error: token ya29.secret expired" >&2; exit 1`);
      const failed = await Effect.runPromise(
        probeAgyUsageLimits({ executablePath: failedBin, env: { PATH: "/usr/bin:/bin" } }).pipe(
          Effect.provide(NodeServices.layer),
        ),
      );
      assert.deepEqual(failed.unavailable, { reason: "probeFailed" });
      assert.equal(failed.unavailable?.message, undefined);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

function makeSnapshot(overrides: Partial<ServerProvider> = {}): ServerProvider {
  return {
    instanceId: ProviderInstanceId.make("antigravity"),
    driver: ProviderDriverKind.make("antigravity"),
    displayName: "Antigravity",
    enabled: true,
    installed: true,
    version: "1.5.25",
    status: "ready",
    auth: { status: "authenticated", type: "oauth-personal", email: "alice@example.com" },
    checkedAt: CHECKED_AT,
    models: [],
    slashCommands: [],
    skills: [],
    ...overrides,
  } as ServerProvider;
}

describe("attachAntigravityUsageLimits", () => {
  it("attaches usage on refreshUsage, preserves good readings on probeFailed, and clears on sign-out or account switch", async () => {
    await Effect.runPromise(
      Effect.scoped(
        Effect.gen(function* () {
          const scope = yield* Scope.Scope;
          const snapshotRef = yield* Ref.make<ServerProvider>(makeSnapshot());
          const liveSnapshotRef = yield* Ref.make(makeSnapshot());
          const pubsub = yield* PubSub.unbounded<ServerProvider>();
          let probeCalls = 0;
          let switchDuringProbe: ServerProvider | undefined;
          let nextProbe = parseAgyUsageOutput(
            JSON.stringify({
              groups: [
                {
                  name: "Gemini Pro",
                  buckets: [{ id: "pro_5h", name: "5-hour", window: "5h", remaining_fraction: 0.6 }],
                },
              ],
            }),
            "2026-12-07T00:01:00.000Z",
          );

          const base: ManagedServerProvider = {
            resolveMaintenance: () => Effect.die("unused"),
            getSnapshot: Ref.get(snapshotRef),
            refresh: Ref.get(snapshotRef),
            applyUsageLimits: () => Effect.void,
            refreshUsage: Effect.void,
            streamChanges: Stream.fromPubSub(pubsub),
          };

          const wrapped = yield* attachAntigravityUsageLimits({
            scope,
            snapshot: base,
            refreshAccount: Ref.get(liveSnapshotRef).pipe(
              Effect.flatMap((snapshot) => Ref.set(snapshotRef, snapshot)),
            ),
            resolveAccount: (snap) =>
              Effect.succeed(
                snap.auth.status === "authenticated" ? (snap.auth.email ?? "signed-in") : null,
              ),
            probeUsage: () =>
              Effect.gen(function* () {
                probeCalls += 1;
                if (switchDuringProbe !== undefined) {
                  yield* Ref.set(liveSnapshotRef, switchDuringProbe);
                  switchDuringProbe = undefined;
                }
                return nextProbe;
              }),
          });
          const refresh = wrapped.refreshUsage;
          assert.ok(refresh);

          yield* refresh;
          const first = yield* wrapped.getSnapshot;
          assert.ok(first.usageLimits);
          const aliceUsage = first.usageLimits;
          assert.equal(aliceUsage.windows[0]?.usedPercent, 40);
          assert.ok(probeCalls >= 1);

          // A transient probe failure retains the previous good windows for the same account.
          nextProbe = parseAgyUsageOutput("invalid", "2026-12-07T00:02:00.000Z");
          yield* refresh;
          const kept = yield* wrapped.getSnapshot;
          assert.equal(kept.usageLimits?.windows[0]?.usedPercent, 40);

          // An external account switch is picked up even without a provider refresh.
          const bob = makeSnapshot({
            auth: { status: "authenticated", type: "oauth-personal", email: "bob@example.com" },
          });
          yield* Ref.set(liveSnapshotRef, bob);
          yield* refresh;
          const switched = yield* wrapped.getSnapshot;
          assert.equal(switched.auth.email, "bob@example.com");
          assert.deepEqual(switched.usageLimits?.windows, []);

          // Discard usage from a probe if the account changes before it returns.
          nextProbe = {
            ...aliceUsage,
            windows: aliceUsage.windows.map((window) => ({ ...window, usedPercent: 70 })),
          };
          yield* refresh;
          assert.equal((yield* wrapped.getSnapshot).usageLimits?.windows[0]?.usedPercent, 70);
          const alice = makeSnapshot();
          switchDuringProbe = alice;
          yield* refresh;
          const switchedDuringProbe = yield* wrapped.getSnapshot;
          assert.equal(switchedDuringProbe.auth.email, alice.auth.email);
          assert.equal(switchedDuringProbe.usageLimits, undefined);

          // Signing out strips usageLimits.
          const signedOut = makeSnapshot({
            status: "warning",
            auth: { status: "unauthenticated", type: "oauth-personal" },
          });
          yield* Ref.set(liveSnapshotRef, signedOut);
          yield* refresh;
          const afterSignOut = yield* wrapped.getSnapshot;
          assert.equal(afterSignOut.usageLimits, undefined);
        }),
      ),
    );
  });
});

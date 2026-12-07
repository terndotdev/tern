// Reads Antigravity account quota usage through the `agy usage --json` CLI
// subcommand and maps its model-group quota buckets onto T3 Code's
// `ServerProviderUsageLimits` contract.

import type {
  ServerProvider,
  ServerProviderUsageLimits,
  ServerProviderUsageWindow,
} from "@t3tools/contracts";
import { collectUint8StreamText } from "@t3tools/provider-core/server/collectStreamText";
import type { ManagedServerProvider } from "@t3tools/provider-core/server/snapshot";
import {
  makeUnavailableUsageLimits,
  makeUsageLimits,
  resolveUsageLimitsAfterProbe,
} from "@t3tools/provider-core/server/usageLimits";
import * as DateTime from "effect/DateTime";
import type * as Duration from "effect/Duration";
import * as Effect from "effect/Effect";
import * as Equal from "effect/Equal";
import * as FileSystem from "effect/FileSystem";
import * as Option from "effect/Option";
import * as Path from "effect/Path";
import * as PubSub from "effect/PubSub";
import * as Ref from "effect/Ref";
import * as Scope from "effect/Scope";
import * as Semaphore from "effect/Semaphore";
import * as Stream from "effect/Stream";
import * as ChildProcess from "effect/process/ChildProcess";
import * as ChildProcessSpawner from "effect/process/ChildProcessSpawner";

const SESSION_MINS = 5 * 60;
const WEEK_MINS = 7 * 24 * 60;
const MONTH_MINS = 30 * 24 * 60;
const USAGE_TIMEOUT: Duration.Input = "15 seconds";
const MAX_USAGE_STDOUT_BYTES = 512 * 1024;
const MAX_USAGE_STDERR_BYTES = 16 * 1024;

interface AgyQuotaBucket {
  readonly id?: unknown;
  readonly name?: unknown;
  readonly description?: unknown;
  readonly window?: unknown;
  readonly disabled?: unknown;
  readonly remaining_fraction?: unknown;
  readonly remaining_amount?: unknown;
  readonly reset_time?: unknown;
}

interface AgyQuotaGroup {
  readonly name?: unknown;
  readonly description?: unknown;
  readonly buckets?: unknown;
}

interface AgyQuotaData {
  readonly description?: unknown;
  readonly groups?: unknown;
}

function nonEmptyString(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function isoFromString(value: unknown): string | undefined {
  const raw = nonEmptyString(value);
  if (raw === undefined) return undefined;
  const dt = DateTime.make(raw);
  // An unused bucket can have the Unix epoch in place of a reset time.
  return Option.isSome(dt) && DateTime.toEpochMillis(dt.value) > 0
    ? DateTime.formatIso(dt.value)
    : undefined;
}

function slugToken(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/gu, "_")
    .replace(/^_+|_+$/gu, "");
}

function inferWindowKind(
  windowText: string | undefined,
  bucketName: string | undefined,
  bucketId: string | undefined,
): {
  readonly kind: ServerProviderUsageWindow["kind"];
  readonly windowDurationMins?: number;
} {
  for (const candidate of [windowText, bucketName, bucketId]) {
    if (!candidate) continue;
    if (
      /\b(?:monthly|month|30\s*d(?:ay)?s?)\b/iu.test(candidate) ||
      /(?:^|[_-])(?:monthly|30d)(?:$|[_-])/iu.test(candidate)
    ) {
      return { kind: "monthly", windowDurationMins: MONTH_MINS };
    }
    if (
      /\b(?:weekly|week|7\s*d(?:ay)?s?|seven[\s_-]*day)\b/iu.test(candidate) ||
      /(?:^|[_-])(?:weekly|7d|seven_day)(?:$|[_-])/iu.test(candidate)
    ) {
      return { kind: "weekly", windowDurationMins: WEEK_MINS };
    }
    if (
      /\b(?:session|5[\s-]*h(?:our|r)?s?|five[\s_-]*hour)\b/iu.test(candidate) ||
      /(?:^|[_-])(?:session|5h|five_hour|five_hours)(?:$|[_-])/iu.test(candidate)
    ) {
      return { kind: "session", windowDurationMins: SESSION_MINS };
    }
  }
  return { kind: "other" };
}

function isPeriodOnlyLabel(text: string, windowText: string | undefined): boolean {
  const normalized = text.trim().toLowerCase().replace(/\s+remaining$/u, "");
  if (windowText !== undefined && normalized === windowText.trim().toLowerCase()) {
    return true;
  }
  return /^(?:(?:rolling|current)\s+)?(?:session|5[\s-]*h(?:our|r)?s?|five[\s_-]*hours?|weekly|week|7[\s-]*d(?:ay)?s?|seven[\s_-]*days?|monthly|month|30[\s-]*d(?:ay)?s?|daily|day|24[\s-]*h(?:our|r)?s?|1[\s-]*d(?:ay)?|hourly|1[\s-]*h(?:our|r)?)(?:\s+(?:limit|quota|window|usage))?$/iu.test(
    normalized,
  );
}

function isGenericGroupName(text: string): boolean {
  return /^(?:models?|model\s+quotas?|quotas?|usage|limits?|overall|account|all\s+models?)$/iu.test(
    text.trim(),
  );
}

function kindDisplayLabel(kind: Exclude<ServerProviderUsageWindow["kind"], "other">): string {
  switch (kind) {
    case "session":
      return "Session";
    case "weekly":
      return "Weekly";
    case "monthly":
      return "Monthly";
  }
}

function resolveScopeName(
  groupName: string | undefined,
  bucketName: string | undefined,
  windowText: string | undefined,
): string | undefined {
  switch (groupName?.toLowerCase()) {
    case "gemini models":
      return "Gemini";
    case "claude and gpt models":
    case "claude models":
      return "Claude";
  }
  if (bucketName !== undefined && !isPeriodOnlyLabel(bucketName, windowText)) {
    return bucketName;
  }
  if (groupName !== undefined && !isGenericGroupName(groupName)) {
    return groupName;
  }
  return undefined;
}

function buildWindowLabel(input: {
  readonly kind: ServerProviderUsageWindow["kind"];
  readonly scopeName: string | undefined;
  readonly windowText: string | undefined;
  readonly bucketName: string | undefined;
  readonly groupName: string | undefined;
}): string {
  if (input.kind !== "other") {
    const base = kindDisplayLabel(input.kind);
    return input.scopeName ? `${base} · ${input.scopeName}` : base;
  }
  if (
    input.windowText !== undefined &&
    input.scopeName !== undefined &&
    !input.scopeName.toLowerCase().includes(input.windowText.toLowerCase())
  ) {
    return `${input.windowText} · ${input.scopeName}`;
  }
  return input.scopeName ?? input.windowText ?? input.bucketName ?? input.groupName ?? "Quota";
}

function extractQuotaData(parsed: unknown): AgyQuotaData | "error" | null {
  if (typeof parsed !== "object" || parsed === null) return null;
  const record = parsed as Record<string, unknown>;

  // Headless `steps.JSONOutput` envelope: `{ status, command: { name, data } }`.
  if (typeof record.status === "string" && record.status !== "SUCCESS") {
    return "error";
  }
  if (typeof record.command === "object" && record.command !== null) {
    const command = record.command as Record<string, unknown>;
    let data: unknown = command.data;
    if (typeof data === "string") {
      try {
        data = JSON.parse(data);
      } catch {
        return null;
      }
    }
    if (typeof data === "object" && data !== null && Array.isArray((data as AgyQuotaData).groups)) {
      return data as AgyQuotaData;
    }
  }

  // Bare `printmode.quotaJSON` object: `{ groups: [...] }`.
  if (Array.isArray(record.groups)) {
    return record as AgyQuotaData;
  }
  return null;
}

/**
 * Parses `agy usage --json` stdout into `ServerProviderUsageLimits`.
 * Supports both the headless `steps.JSONOutput` envelope (`command.data.groups`)
 * and a bare `quotaJSON` object (`groups`).
 */
export function parseAgyUsageOutput(
  stdout: string,
  checkedAt: string,
): ServerProviderUsageLimits {
  const trimmed = stdout.trim();
  if (!trimmed) {
    return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
  }
  const data = extractQuotaData(parsed);
  if (data === null || data === "error" || !Array.isArray(data.groups)) {
    return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
  }

  const windows: ServerProviderUsageWindow[] = [];
  const seenIds = new Map<string, number>();

  for (const rawGroup of data.groups) {
    if (typeof rawGroup !== "object" || rawGroup === null) continue;
    const group = rawGroup as AgyQuotaGroup;
    const groupName = nonEmptyString(group.name);
    if (!Array.isArray(group.buckets)) continue;

    for (const rawBucket of group.buckets) {
      if (typeof rawBucket !== "object" || rawBucket === null) continue;
      const bucket = rawBucket as AgyQuotaBucket;
      if (bucket.disabled === true) continue;
      if (
        typeof bucket.remaining_fraction !== "number" ||
        !Number.isFinite(bucket.remaining_fraction)
      ) {
        continue;
      }
      const remaining = Math.max(0, Math.min(1, bucket.remaining_fraction));
      const usedPercent = remaining === 0
        ? 100
        : Math.min(99.99, Math.round((1 - remaining) * 10_000) / 100);
      const bucketId = nonEmptyString(bucket.id);
      const bucketName = nonEmptyString(bucket.name);
      const windowText = nonEmptyString(bucket.window);
      const { kind, windowDurationMins } = inferWindowKind(windowText, bucketName, bucketId);
      const scopeName = resolveScopeName(groupName, bucketName, windowText);
      const label = buildWindowLabel({ kind, scopeName, windowText, bucketName, groupName });
      const resetsAt = isoFromString(bucket.reset_time);

      const baseId =
        bucketId ??
        (slugToken([groupName, bucketName, windowText].filter(Boolean).join("_")) || "quota");
      const count = seenIds.get(baseId) ?? 0;
      seenIds.set(baseId, count + 1);
      const id = count === 0 ? baseId : `${baseId}_${count + 1}`;

      windows.push({
        id,
        kind,
        label,
        usedPercent,
        ...(resetsAt ? { resetsAt } : {}),
        ...(windowDurationMins !== undefined ? { windowDurationMins } : {}),
      });
    }
  }

  if (windows.length === 0) {
    return makeUnavailableUsageLimits({ checkedAt, reason: "unsupported" });
  }
  return makeUsageLimits({ checkedAt, windows });
}

function classifyFailureOutput(stderr: string, stdout: string): "unsupported" | "probeFailed" {
  const combined = `${stderr}\n${stdout}`.toLowerCase();
  if (
    combined.includes("unknown command") ||
    combined.includes("unknown subcommand") ||
    combined.includes("unknown flag") ||
    combined.includes("flag provided but not defined") ||
    combined.includes('unexpected argument "usage"')
  ) {
    return "unsupported";
  }
  return "probeFailed";
}

/**
 * Spawns `<executablePath> usage --json` in a bounded subprocess and returns
 * the parsed `ServerProviderUsageLimits`. Never surfaces raw command output.
 */
export const probeAgyUsageLimits = Effect.fn("AntigravityUsageLimits.probe")(function* (input: {
  readonly executablePath: string;
  readonly env: NodeJS.ProcessEnv;
  readonly timeout?: Duration.Input;
  readonly profile?: {
    readonly tokenPath: string;
    readonly directory?: string;
    readonly matchesAccount?: (token: Uint8Array) => boolean;
  };
}): Effect.fn.Return<
  ServerProviderUsageLimits,
  never,
  ChildProcessSpawner.ChildProcessSpawner | FileSystem.FileSystem | Path.Path
> {
  const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
  const checkedAt = DateTime.formatIso(yield* DateTime.now);
  const env: NodeJS.ProcessEnv = {
    ...input.env,
    AGY_CLI_DISABLE_AUTO_UPDATE: "true",
  };
  const result = yield* Effect.scoped(
    Effect.gen(function* () {
      if (input.profile !== undefined) {
        const fs = yield* FileSystem.FileSystem;
        const path = yield* Path.Path;
        const token = yield* fs.readFile(input.profile.tokenPath);
        if (input.profile.matchesAccount?.(token) === false) return null;
        const home = yield* fs.makeTempDirectoryScoped({
          directory: input.profile.directory,
          prefix: "usage-",
        });
        // `agy usage` reads the CLI login under HOME even when GEMINI_HOME is set.
        const cliDirectory = path.join(home, ".gemini", "antigravity-cli");
        yield* fs.makeDirectory(cliDirectory, { recursive: true, mode: 0o700 });
        yield* fs.writeFile(path.join(cliDirectory, "antigravity-oauth-token"), token, {
          mode: 0o600,
        });
        env.HOME = home;
        env.USERPROFILE = home;
        env.GEMINI_HOME = path.join(home, ".gemini");
        env.AGY_CLI_FORCE_FILE_TOKEN_STORAGE = "true";
      }
      const child = yield* spawner.spawn(
        ChildProcess.make(input.executablePath, ["usage", "--json"], {
          env,
          extendEnv: false,
          shell: false,
        }),
      );
      const [stdout, stderr, exitCode] = yield* Effect.all(
        [
          collectUint8StreamText({ stream: child.stdout, maxBytes: MAX_USAGE_STDOUT_BYTES }),
          collectUint8StreamText({ stream: child.stderr, maxBytes: MAX_USAGE_STDERR_BYTES }),
          child.exitCode,
        ],
        { concurrency: "unbounded" },
      );
      return { stdout, stderr, exitCode: Number(exitCode) };
    }),
  ).pipe(
    Effect.timeoutOption(input.timeout ?? USAGE_TIMEOUT),
    Effect.map((option) => (Option.isSome(option) ? option.value : null)),
    Effect.orElseSucceed(() => null),
  );

  if (result === null) {
    return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
  }
  if (result.exitCode !== 0) {
    return makeUnavailableUsageLimits({
      checkedAt,
      reason: classifyFailureOutput(result.stderr.text, result.stdout.text),
    });
  }
  if (result.stdout.truncated) {
    return makeUnavailableUsageLimits({ checkedAt, reason: "probeFailed" });
  }
  return parseAgyUsageOutput(result.stdout.text, checkedAt);
});

interface UsageState {
  readonly accountKey: string | undefined;
  readonly usageLimits: ServerProviderUsageLimits | undefined;
  readonly initialProbedAccount: string | undefined;
}

const EMPTY_USAGE_STATE: UsageState = {
  accountKey: undefined,
  usageLimits: undefined,
  initialProbedAccount: undefined,
};

function withUsageLimits(
  snapshot: ServerProvider,
  usageLimits: ServerProviderUsageLimits | undefined,
): ServerProvider {
  if (snapshot.usageLimits === usageLimits) return snapshot;
  const { usageLimits: _previous, ...rest } = snapshot;
  return usageLimits !== undefined ? { ...rest, usageLimits } : rest;
}

function accountKeyFor(
  snapshot: ServerProvider,
  overrideKey: string | undefined,
): string | undefined {
  const key = overrideKey ?? snapshot.auth.email ?? snapshot.auth.workspaceId;
  return key?.trim() ? key.trim().toLowerCase() : undefined;
}

/**
 * Wraps an Antigravity `ManagedServerProvider` snapshot source to attach
 * `usageLimits`, handle `refreshUsage`, trigger one background read once
 * authenticated, and clear stale limits on sign-out or account switch.
 */
export const attachAntigravityUsageLimits = Effect.fn(
  "AntigravityUsageLimits.attach",
)(function* (input: {
  readonly scope: Scope.Scope;
  readonly snapshot: ManagedServerProvider;
  /** Refreshes externally managed sign-in before the probe and before publishing. */
  readonly refreshAccount?: Effect.Effect<void>;
  /** Returns the account identity key when signed in, or `null` when usage cannot be read. */
  readonly resolveAccount: (snapshot: ServerProvider) => Effect.Effect<string | null>;
  /** Probes current usage limits for the active Antigravity instance. */
  readonly probeUsage: (account: string) => Effect.Effect<ServerProviderUsageLimits | undefined>;
}): Effect.fn.Return<ManagedServerProvider> {
  const stateRef = yield* Ref.make<UsageState>(EMPTY_USAGE_STATE);
  const changesPubSub = yield* Effect.acquireRelease(
    PubSub.unbounded<ServerProvider>(),
    PubSub.shutdown,
  ).pipe(Effect.provideService(Scope.Scope, input.scope));
  const lastPublishedRef = yield* Ref.make<ServerProvider | undefined>(undefined);
  const refreshSemaphore = yield* Semaphore.make(1);
  const refreshQueued = yield* Ref.make<symbol | null>(null);
  const probeSnapshot = Effect.gen(function* () {
    const snapshot = yield* input.snapshot.getSnapshot;
    if (!snapshot.enabled || !snapshot.installed || input.refreshAccount === undefined) {
      return snapshot;
    }
    yield* input.refreshAccount;
    return yield* input.snapshot.getSnapshot;
  });

  const applyUsageToSnapshot = Effect.fnUntraced(function* (snapshot: ServerProvider) {
    if (!snapshot.enabled || !snapshot.installed || snapshot.auth.status === "unauthenticated") {
      return withUsageLimits(snapshot, undefined);
    }
    const account = yield* input.resolveAccount(snapshot);
    if (account === null) {
      return withUsageLimits(snapshot, undefined);
    }
    const key = accountKeyFor(snapshot, account);
    const state = yield* Ref.get(stateRef);
    const sameAccount =
      state.accountKey === undefined || key === undefined || state.accountKey === key;
    return withUsageLimits(snapshot, sameAccount ? state.usageLimits : undefined);
  });

  const publish = Effect.fnUntraced(function* (snapshot: ServerProvider) {
    const changed = yield* Ref.modify(lastPublishedRef, (previous) =>
      previous !== undefined && Equal.equals(previous, snapshot)
        ? [false, previous]
        : [true, snapshot],
    );
    if (changed) {
      yield* PubSub.publish(changesPubSub, snapshot);
    }
  });

  const runProbeOnce = Effect.fn("AntigravityUsageLimits.runProbeOnce")(function* () {
    const before = yield* probeSnapshot;
    if (!before.enabled || !before.installed || before.auth.status === "unauthenticated") {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      yield* publish(withUsageLimits(before, undefined));
      return;
    }
    const beforeAccount = yield* input.resolveAccount(before);
    if (beforeAccount === null) {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      yield* publish(withUsageLimits(before, undefined));
      return;
    }
    const beforeKey = accountKeyFor(before, beforeAccount);
    const probed = yield* input.probeUsage(beforeAccount);
    const after = yield* probeSnapshot;
    if (!after.enabled || !after.installed || after.auth.status === "unauthenticated") {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      yield* publish(withUsageLimits(after, undefined));
      return;
    }
    const afterAccount = yield* input.resolveAccount(after);
    if (afterAccount === null) {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      yield* publish(withUsageLimits(after, undefined));
      return;
    }
    const afterKey = accountKeyFor(after, afterAccount);
    // Discard if the account switched while the probe subprocess was running.
    if (beforeKey !== undefined && afterKey !== undefined && beforeKey !== afterKey) {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      yield* publish(withUsageLimits(after, undefined));
      return;
    }
    const nextLimits = yield* Ref.modify(stateRef, (state) => {
      const sameAccount =
        state.accountKey === undefined || afterKey === undefined || state.accountKey === afterKey;
      const resolved = resolveUsageLimitsAfterProbe({
        published: sameAccount ? state.usageLimits : undefined,
        probed,
      });
      return [
        resolved,
        {
          accountKey: afterKey,
          usageLimits: resolved,
          initialProbedAccount: afterKey ?? state.initialProbedAccount,
        },
      ] as const;
    });
    yield* publish(withUsageLimits(after, nextLimits));
  });

  const refreshUsage = Effect.fn("AntigravityUsageLimits.refreshUsage")(function* () {
    const claim = Symbol();
    const release = Ref.update(refreshQueued, (queued) => (queued === claim ? null : queued));
    yield* Effect.uninterruptibleMask((restore) =>
      Ref.modify(refreshQueued, (queued) => [queued !== null, queued ?? claim]).pipe(
        Effect.flatMap((held) =>
          held
            ? Effect.void
            : restore(
                refreshSemaphore.withPermits(1)(release.pipe(Effect.andThen(runProbeOnce()))),
              ).pipe(Effect.onInterrupt(() => release)),
        ),
      ),
    );
  });

  const maybeTriggerInitialProbe = Effect.fnUntraced(function* (snapshot: ServerProvider) {
    if (!snapshot.enabled || !snapshot.installed || snapshot.auth.status === "unauthenticated") {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      return;
    }
    const account = yield* input.resolveAccount(snapshot);
    if (account === null) {
      yield* Ref.set(stateRef, EMPTY_USAGE_STATE);
      return;
    }
    const key = accountKeyFor(snapshot, account) ?? "signed-in";
    const shouldStart = yield* Ref.modify(stateRef, (state) => {
      const switched = state.accountKey !== undefined && state.accountKey !== key;
      if (state.initialProbedAccount === key && !switched) {
        return [false, state] as const;
      }
      return [
        true,
        {
          accountKey: key,
          usageLimits: switched ? undefined : state.usageLimits,
          initialProbedAccount: key,
        },
      ] as const;
    });
    if (shouldStart) {
      yield* refreshUsage().pipe(Effect.ignoreCause({ log: true }), Effect.forkIn(input.scope));
    }
  });

  yield* Stream.runForEach(input.snapshot.streamChanges, (snapshot) =>
    Effect.gen(function* () {
      yield* maybeTriggerInitialProbe(snapshot);
      yield* publish(yield* applyUsageToSnapshot(snapshot));
    }),
  ).pipe(Effect.ignoreCause({ log: true }), Effect.forkIn(input.scope));

  // If the underlying snapshot is already authenticated at creation time, kick off an initial read.
  yield* input.snapshot.getSnapshot.pipe(
    Effect.flatMap(maybeTriggerInitialProbe),
    Effect.ignoreCause({ log: true }),
    Effect.forkIn(input.scope),
  );

  const getSnapshot = input.snapshot.getSnapshot.pipe(Effect.flatMap(applyUsageToSnapshot));

  const refresh = input.snapshot.refresh.pipe(
    Effect.tap((snapshot) =>
      snapshot.enabled && snapshot.installed && snapshot.auth.status !== "unauthenticated"
        ? refreshUsage().pipe(Effect.ignoreCause({ log: true }))
        : Ref.set(stateRef, EMPTY_USAGE_STATE),
    ),
    Effect.andThen(getSnapshot),
  );

  return {
    ...input.snapshot,
    getSnapshot,
    refresh,
    refreshUsage: refreshUsage(),
    get streamChanges() {
      return Stream.fromPubSub(changesPubSub);
    },
  } satisfies ManagedServerProvider;
});

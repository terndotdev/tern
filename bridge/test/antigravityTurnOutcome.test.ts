import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import * as NodeSqlite from "node:sqlite";
import { describe, it } from "node:test";

import type { OrchestrationV2ProviderFailure } from "@t3tools/contracts";
import * as Effect from "effect/Effect";
import * as TestClock from "effect/testing/TestClock";
import type * as EffectAcpSchema from "effect-acp/compat";

import { watchLocalAntigravityPromptOutcome } from "../src/antigravityTurnOutcome.ts";

const TOOL_CALL = 8;
const USER_INPUT = 14;
const PLANNER_RESPONSE = 15;
const ERROR_MESSAGE = 17;
const NATIVE_TOOL_RESULT = 132;

const errorPayload = (error: string) =>
  Buffer.concat([
    Buffer.from([0x0a, 0x24]),
    Buffer.from(
      `Agent execution terminated due to error.\u0012agent executor error: ${error}: ${error}\n(1) attached stack trace\n  -- stack trace:`,
    ),
  ]);

const AGY_1_5_LOCAL_QUOTA_ERROR = Buffer.concat([
  Buffer.from([0x12, 0x67]),
  Buffer.from(
    [
      "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
      "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
      "HTTP 429 Too Many Requests",
      "",
      JSON.stringify(
        {
          error: {
            code: 429,
            details: [
              {
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                domain: "cloudcode-pa.googleapis.com",
                metadata: {
                  model: "gemini-4-neon-high",
                  quotaResetDelay: "3h3m39.471747671s",
                  quotaResetTimeStamp: "2026-12-06T13:03:26Z",
                  uiMessage: "true",
                },
                reason: "QUOTA_EXHAUSTED",
              },
              {
                "@type": "type.googleapis.com/google.rpc.RetryInfo",
                retryDelay: "11019.471747671s",
              },
            ],
            message:
              "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
            status: "RESOURCE_EXHAUSTED",
          },
        },
        null,
        2,
      ),
    ].join("\n"),
  ),
]);

const STATUS_QUOTA_ERROR = Buffer.concat([
  Buffer.from([0x12, 0x6e]),
  Buffer.from(
    "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4m42s.",
  ),
]);

const QUOTA_ERROR = errorPayload(
  "Error 429, Message: Quota exhausted for test model., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.RetryInfo retryDelay:42s] map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:googleapis.com metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:soon] reason:QUOTA_EXHAUSTED]]",
);

const JSON_ONLY_QUOTA_ERROR = Buffer.from(
  JSON.stringify({
    error: {
      code: 429,
      status: "RESOURCE_EXHAUSTED",
      message: "Quota exhausted.",
      details: [
        {
          "@type": "type.googleapis.com/google.rpc.ErrorInfo",
          reason: "QUOTA_EXHAUSTED",
          metadata: {
            quotaResetDelay: "120s",
          },
        },
      ],
    },
  }),
);

const RATE_LIMIT_ERROR = errorPayload(
  "Error 429, Message: Resource has been exhausted (e.g. check quota)., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:cloudcode-pa.googleapis.com reason:RATE_LIMIT_EXCEEDED] map[@type:type.googleapis.com/google.rpc.RetryInfo retryDelay:42s]]",
);

const INVALID_SIGNATURE_ERROR = errorPayload(
  'Error 400, Message: {"type":"error","error":{"type":"invalid_request_error","message":"messages.3.content.0: Invalid `signature` in `thinking` block"}}, Status: INVALID_ARGUMENT, Details: []',
);

const VERIFICATION_URL =
  "https://accounts.google.com/v3/signin/continue?plt=fixture&flowName=GlifWebSignIn";
const VERIFICATION_ERROR = errorPayload(
  `Verification Required\u0012PERMISSION_DENIED (code 403): Verify your account to continue.\u001aHTTP 403 Forbidden\n\n${JSON.stringify(
    {
      error: {
        code: 403,
        details: [
          {
            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
            domain: "cloudcode-pa.googleapis.com",
            metadata: { validation_url: VERIFICATION_URL },
            reason: "VALIDATION_REQUIRED",
          },
        ],
        message: "Verify your account to continue.",
        status: "PERMISSION_DENIED",
      },
    },
  )}\n`,
);

const NOT_FOUND_ERROR = Buffer.concat([
  Buffer.from([0x12, 0x37]),
  Buffer.from(
    'NOT_FOUND (code 404): Requested entity was not found.\u001a\u0080\u0001HTTP 404 Not Found\n\n{"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND"}}',
  ),
]);

const QUOTED_QUOTA_PROSE = Buffer.from(
  [
    "Usage Limit Reached",
    "",
    "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
    'RESOURCE_EXHAUSTED (code 429): {"reason": "QUOTA_EXHAUSTED", "quotaResetTimeStamp": "2026-12-06T13:03:26Z"}',
  ].join("\n"),
);

const reusable = (failure: OrchestrationV2ProviderFailure) =>
  ({ failure, threadDisposition: "reusable" }) as const;

const runEffect = <A, E>(effect: Effect.Effect<A, E>) =>
  Effect.runPromise(effect.pipe(Effect.provide(TestClock.layer())));

function appendDbSteps(
  dbPath: string,
  steps: ReadonlyArray<readonly [number, Uint8Array, number?]>,
  nextIndexRef: { value: number },
  options?: { readonly wal?: boolean },
) {
  fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  const database = new NodeSqlite.DatabaseSync(dbPath);
  try {
    if (options?.wal) {
      database.exec("PRAGMA journal_mode = WAL");
    }
    database.exec(
      "CREATE TABLE IF NOT EXISTS steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, step_payload BLOB)",
    );
    const insert = database.prepare("INSERT INTO steps VALUES (?, ?, ?, ?)");
    for (const [type, payload, status] of steps) {
      insert.run(nextIndexRef.value++, type, status ?? 3, payload);
    }
  } finally {
    database.close();
  }
}

describe("watchLocalAntigravityPromptOutcome", () => {
  it("detects local antigravity-cli quota exhaustion, resetAt, and ignores prose/tool false positives", async () => {
    const geminiHome = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-local-outcome-"));
    try {
      const sessionId = "c4f07662-54fd-4090-b831-bbfa514a775d";
      const dbPath = path.join(geminiHome, "antigravity-cli", "conversations", `${sessionId}.db`);
      const nextIndex = { value: 0 };

      const runTurn = (
        steps: ReadonlyArray<readonly [number, Uint8Array, number?]>,
        result: EffectAcpSchema.PromptResponse = { stopReason: "end_turn" },
        options?: { readonly retired?: boolean },
      ) =>
        runEffect(
          Effect.gen(function* () {
            const check = yield* watchLocalAntigravityPromptOutcome(geminiHome, sessionId);
            appendDbSteps(dbPath, steps, nextIndex);
            return yield* check(result, options);
          }),
        );

      const input = Buffer.from("Run the check.");
      const reply = Buffer.from("OK");

      // First turn creates `antigravity-cli/conversations/<sessionId>.db` and hits quota immediately.
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, AGY_1_5_LOCAL_QUOTA_ERROR],
        ]),
        reusable({
          class: "usage_limit",
          message:
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
          code: "RESOURCE_EXHAUSTED",
          retryable: true,
          resetAt: "2026-12-06T13:03:26.000Z",
        }),
      );

      // Model prose and tool calls quoting quota messages must NOT be misclassified.
      assert.equal(
        await runTurn(
          [
            [USER_INPUT, input],
            [NATIVE_TOOL_RESULT, QUOTED_QUOTA_PROSE],
            [PLANNER_RESPONSE, QUOTED_QUOTA_PROSE],
          ],
          { stopReason: "end_turn", usage: { inputTokens: 10, outputTokens: 20, totalTokens: 30 } },
        ),
        undefined,
      );

      assert.equal(
        await runTurn([
          [USER_INPUT, input],
          [TOOL_CALL, QUOTED_QUOTA_PROSE],
          [PLANNER_RESPONSE, reply],
        ]),
        undefined,
      );

      // Status-line quota message without JSON falls back to `Resets in ...` relative to `now`.
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, STATUS_QUOTA_ERROR],
        ]),
        reusable({
          class: "usage_limit",
          message:
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4m42s.",
          code: "RESOURCE_EXHAUSTED",
          retryable: true,
          resetAt: "1970-01-01T00:04:42.000Z",
        }),
      );

      // Retired prompt keeps absolute `quotaResetTimeStamp` from JSON, and drops relative-only delays.
      assert.equal(
        (
          (await runTurn(
            [
              [USER_INPUT, input],
              [ERROR_MESSAGE, AGY_1_5_LOCAL_QUOTA_ERROR],
            ],
            { stopReason: "end_turn" },
            { retired: true },
          )) as { readonly failure: OrchestrationV2ProviderFailure }
        ).failure.resetAt,
        "2026-12-06T13:03:26.000Z",
      );
      assert.equal(
        (
          (await runTurn(
            [
              [USER_INPUT, input],
              [ERROR_MESSAGE, STATUS_QUOTA_ERROR],
            ],
            { stopReason: "end_turn" },
            { retired: true },
          )) as { readonly failure: OrchestrationV2ProviderFailure }
        ).failure.resetAt,
        undefined,
      );

      // Go-style QUOTA_EXHAUSTED, JSON-only QUOTA_EXHAUSTED, and plain 429 rate-limit errors.
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, QUOTA_ERROR],
        ]),
        reusable({
          class: "usage_limit",
          message: "You have reached your Antigravity quota for this period.",
          code: "RESOURCE_EXHAUSTED",
          retryable: true,
          resetAt: "1970-01-01T01:00:00.000Z",
        }),
      );
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, JSON_ONLY_QUOTA_ERROR],
        ]),
        reusable({
          class: "usage_limit",
          message: "You have reached your Antigravity quota for this period.",
          code: "QUOTA_EXHAUSTED",
          retryable: true,
          resetAt: "1970-01-01T00:02:00.000Z",
        }),
      );
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, RATE_LIMIT_ERROR],
        ]),
        reusable({
          class: "usage_limit",
          message: "Resource has been exhausted (e.g. check quota).",
          code: "RESOURCE_EXHAUSTED",
          retryable: true,
          resetAt: "1970-01-01T00:00:42.000Z",
        }),
      );

      // Non-quota Antigravity error steps in local CLI DBs are classified accurately too.
      assert.equal(
        (
          (await runTurn([
            [USER_INPUT, input],
            [ERROR_MESSAGE, INVALID_SIGNATURE_ERROR],
          ])) as { readonly threadDisposition: string }
        ).threadDisposition,
        "broken",
      );
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [ERROR_MESSAGE, VERIFICATION_ERROR],
        ]),
        reusable({
          class: "permission_error",
          message: "Verify your Google account, then retry this turn.",
          code: "VALIDATION_REQUIRED",
          retryable: false,
          verificationUrl: VERIFICATION_URL,
        }),
      );
      assert.deepEqual(
        await runTurn([
          [USER_INPUT, input],
          [PLANNER_RESPONSE, reply],
          [ERROR_MESSAGE, NOT_FOUND_ERROR],
        ]),
        {
          ...reusable({
            class: "provider_error",
            message: "Requested entity was not found.",
            code: "NOT_FOUND",
            retryable: true,
          }),
          resumeWith: "continue",
        },
      );

      // Retired turn with a completed planner response reports "completed".
      assert.equal(
        await runTurn(
          [
            [USER_INPUT, input],
            [PLANNER_RESPONSE, reply, 3],
          ],
          { stopReason: "end_turn" },
          { retired: true },
        ),
        "completed",
      );
    } finally {
      fs.rmSync(geminiHome, { recursive: true, force: true });
    }
  });

  it("reads live WAL-mode databases while an agy process still holds the WAL", async () => {
    const geminiHome = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-wal-outcome-"));
    try {
      const sessionId = "802cae92-b4f3-49f0-8cbf-7e33581e801a";
      const dbPath = path.join(geminiHome, "antigravity-cli", "conversations", `${sessionId}.db`);
      const nextIndex = { value: 0 };
      appendDbSteps(
        dbPath,
        [
          [USER_INPUT, Buffer.from("hello")],
          [PLANNER_RESPONSE, Buffer.from("hi")],
        ],
        nextIndex,
        { wal: true },
      );

      // Keep a writer connection open with uncheckpointed WAL frames (simulating live `agy acp`).
      const writer = new NodeSqlite.DatabaseSync(dbPath);
      try {
        writer.exec("PRAGMA wal_autocheckpoint = 0");
        const outcome = await runEffect(
          Effect.gen(function* () {
            const check = yield* watchLocalAntigravityPromptOutcome(geminiHome, sessionId);
            writer
              .prepare("INSERT INTO steps VALUES (?, ?, ?, ?)")
              .run(nextIndex.value++, ERROR_MESSAGE, 3, AGY_1_5_LOCAL_QUOTA_ERROR);
            return yield* check({ stopReason: "end_turn" });
          }),
        );
        assert.deepEqual(
          outcome,
          reusable({
            class: "usage_limit",
            message:
              "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h3m39s.",
            code: "RESOURCE_EXHAUSTED",
            retryable: true,
            resetAt: "2026-12-06T13:03:26.000Z",
          }),
        );
      } finally {
        writer.close();
      }
    } finally {
      fs.rmSync(geminiHome, { recursive: true, force: true });
    }
  });

  it("rejects symlinked directories or session DBs and still honors typed refusal", async () => {
    const geminiHome = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-symlink-outcome-"));
    try {
      const conversations = path.join(geminiHome, "antigravity-cli", "conversations");
      fs.mkdirSync(conversations, { recursive: true });
      const own = "e6aba774-5472-4277-b6ee-27b2e05570a7";
      const peer = "0d9c2b4e-1111-4222-8333-944455556666";
      const nextIndex = { value: 0 };
      appendDbSteps(
        path.join(conversations, `${peer}.db`),
        [[USER_INPUT, Buffer.from("peer")]],
        nextIndex,
      );
      fs.symlinkSync(
        path.join(conversations, `${peer}.db`),
        path.join(conversations, `${own}.db`),
      );

      await runEffect(
        Effect.gen(function* () {
          const check = yield* watchLocalAntigravityPromptOutcome(geminiHome, own);
          appendDbSteps(
            path.join(conversations, `${peer}.db`),
            [[ERROR_MESSAGE, AGY_1_5_LOCAL_QUOTA_ERROR]],
            nextIndex,
          );
          assert.equal(yield* check({ stopReason: "end_turn" }), undefined);
          assert.deepEqual(
            yield* check({ stopReason: "refusal" }),
            reusable({
              class: "usage_limit",
              message: "You have reached your Antigravity quota for this period.",
              code: "QUOTA_EXHAUSTED",
              retryable: true,
            }),
          );
        }),
      );

      // A symlinked `antigravity-cli` directory is also rejected before the prompt.
      const linkedHome = fs.mkdtempSync(path.join(os.tmpdir(), "tern-agy-linked-dir-"));
      try {
        fs.symlinkSync(
          path.join(geminiHome, "antigravity-cli"),
          path.join(linkedHome, "antigravity-cli"),
        );
        await runEffect(
          Effect.gen(function* () {
            const check = yield* watchLocalAntigravityPromptOutcome(linkedHome, peer);
            appendDbSteps(
              path.join(conversations, `${peer}.db`),
              [[ERROR_MESSAGE, AGY_1_5_LOCAL_QUOTA_ERROR]],
              nextIndex,
            );
            assert.equal(yield* check({ stopReason: "end_turn" }), undefined);
          }),
        );
      } finally {
        fs.rmSync(linkedHome, { recursive: true, force: true });
      }
    } finally {
      fs.rmSync(geminiHome, { recursive: true, force: true });
    }
  });
});

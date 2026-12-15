// The probe tern-server checks Claude Code with: it starts with a prompt that never comes, so no
// message reaches the model, and reports what it says at start.
import type { Options, SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";

import { signalProcessGroup, spawnClaudeProcessGroup } from "./process.ts";
import type { Sdk } from "./sdk.ts";

/** How long a probe that must finish may take to answer. No renewal takes this long, so one that
 * does hangs, and would keep its folder for good. */
const ANSWER_WAIT_MS = 300_000;
/** How long a probe that must finish gives Claude Code to exit once its prompt ended. */
const EXIT_WAIT_MS = 15_000;
/** How long it then gets to exit once it was told to stop. */
const STOP_WAIT_MS = 10_000;

/** How long an answer may come after the exit it was written before. */
const ANSWER_DRAIN_MS = 1_000;

/** What tern-server sends in `claude.probe`. */
export interface ProbeParams {
  readonly options: Record<string, unknown>;
  /** Also read the usage limits. */
  readonly usage: boolean;
  /** Also read the CLI's settings. */
  readonly settings: boolean;
  /** Claude Code may be renewing its sign-in, whose new refresh token is lost if it is stopped
   * on the way: cancelling the request does not stop it, and the answer comes once it exited. */
  readonly finish: boolean;
}

/** Resolves after `ms`, without keeping this program alive. */
function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms).unref());
}

/** The probes that must finish, which this program waits for before it exits. */
const finishing = new Set<Promise<unknown>>();

/** Waits for the probes that must finish, at most `ms`, as this program stops. */
export async function probesFinished(ms: number): Promise<void> {
  if (finishing.size === 0) return;
  await Promise.race([Promise.allSettled(finishing), delay(ms)]);
}

/** Runs a probe: `{init, usage?, settings?}`, each optional read `{ok}` or `{error}`. */
export function probe(sdk: Sdk, params: ProbeParams, signal: AbortSignal): Promise<unknown> {
  if (!params.finish) return runStoppable(sdk, params, signal);
  const running = runToExit(sdk, params);
  finishing.add(running);
  const done = () => finishing.delete(running);
  running.then(done, done);
  return running;
}

/** A probe that cancelling its request stops. */
async function runStoppable({ query }: Sdk, params: ProbeParams, signal: AbortSignal): Promise<unknown> {
  const abort = new AbortController();
  const stop = () => abort.abort();
  signal.addEventListener("abort", stop, { once: true });
  const runtime = query({
    prompt: promptUntil(
      new Promise((resolve) => abort.signal.addEventListener("abort", () => resolve(), { once: true })),
    ),
    options: { ...(params.options as Options), abortController: abort },
  });
  try {
    return await read(runtime, params);
  } finally {
    signal.removeEventListener("abort", stop);
    abort.abort();
    runtime.close();
  }
}

/** A probe that ends as a finished query does: its prompt ends, which closes Claude Code's
 * input, and Claude Code exits on its own. Only one that stays long after it answered is
 * stopped. */
async function runToExit({ query }: Sdk, params: ProbeParams): Promise<unknown> {
  let endPrompt = () => {};
  const promptEnd = new Promise<void>((resolve) => (endPrompt = resolve));
  let exitDone = () => {};
  const exited = new Promise<true>((resolve) => (exitDone = () => resolve(true)));
  let pid: number | undefined;
  const runtime = query({
    prompt: promptUntil(promptEnd),
    options: {
      ...(params.options as Options),
      spawnClaudeCodeProcess: (spawnOptions) => {
        const child = spawnClaudeProcessGroup(spawnOptions, {
          // It is gone before the probe is answered, so tern-server has nothing to record.
          record: async () => {},
          onStderr: () => {},
          onStderrClose: () => {},
          onExit: exitDone,
        });
        // A spawn that fails emits only "error".
        child.once("error", exitDone);
        pid = child.pid;
        return child;
      },
    },
  });
  // Read to the end, so Claude Code never waits on a full pipe. How it ends is not the answer.
  const drained = (async () => {
    for await (const _ of runtime);
  })().catch(() => {});
  const exitedEarly = exited.then(async (): Promise<never> => {
    // What it wrote before it exited is read first.
    await delay(ANSWER_DRAIN_MS);
    throw new Error("Claude Code exited before it answered.");
  });
  exitedEarly.catch(() => {});
  let answerTimer: NodeJS.Timeout | undefined;
  const hung = new Promise<never>((_, reject) => {
    const fail = () => reject(new Error("Claude Code did not answer."));
    answerTimer = setTimeout(fail, ANSWER_WAIT_MS);
  });
  try {
    return await Promise.race([read(runtime, params), exitedEarly, hung]);
  } finally {
    clearTimeout(answerTimer);
    endPrompt();
    if (pid !== undefined && !(await Promise.race([exited, delay(EXIT_WAIT_MS)]))) {
      runtime.close();
      if (!(await Promise.race([exited, delay(STOP_WAIT_MS)]))) signalProcessGroup(pid, "SIGKILL");
    }
    await Promise.race([drained, delay(STOP_WAIT_MS)]);
    runtime.close();
  }
}

/** A prompt with no message, which ends with `end`. */
// oxlint-disable-next-line require-yield -- never yields, so no prompt reaches the model
async function* promptUntil(end: Promise<void>): AsyncGenerator<SDKUserMessage> {
  await end;
}

async function read(runtime: ReturnType<Sdk["query"]>, params: ProbeParams): Promise<unknown> {
  const init = await runtime.initializationResult();
  const optional = (run: () => Promise<unknown>) =>
    run().then(
      (value) => ({ ok: value ?? null }),
      (cause: unknown) => ({ error: cause instanceof Error ? cause.message : String(cause) }),
    );
  const [usage, settings] = await Promise.all([
    params.usage
      ? optional(() =>
          runtime.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({ skipBehaviors: true }),
        )
      : undefined,
    params.settings
      ? optional(async () => {
          const getSettings: unknown = Reflect.get(runtime, "getSettings");
          return typeof getSettings === "function" ? await Reflect.apply(getSettings, runtime, []) : null;
        })
      : undefined,
  ]);
  return {
    init,
    ...(usage === undefined ? {} : { usage }),
    ...(settings === undefined ? {} : { settings }),
  };
}

// A Codex binary for the own-mode differential. Its transcript uses the
// CodexAppServerReplayTranscript format from effect-codex-app-server/replay.
import { appendFileSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";

const [, , transcriptPath, workspace, log, ...args] = process.argv;
if (args.includes("--version")) {
  console.log("codex-cli 0.159.0");
  process.exit(0);
}
if (args[0] !== "app-server") {
  console.error("fake Codex only supports app-server and --version");
  process.exit(1);
}
if (args.includes("--help")) {
  console.log("Usage: codex app-server --listen stdio://");
  process.exit(0);
}

const transcript = JSON.parse(readFileSync(transcriptPath, "utf8"));
if (transcript.provider !== "codex" || transcript.protocol !== "codex.app-server") {
  throw new Error("not a Codex app-server transcript");
}
if (transcript.metadata?.verifyInstanceLaunch &&
    (!args.includes("fixture.label=two words") || process.env.CODEX_REPLAY_FIXTURE !== "instance-env")) {
  appendFileSync(log, "replay-error: missing instance launch arguments or environment\n");
  process.exit(1);
}
const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
const requestIds = new Map();
const send = (frame) => process.stdout.write(JSON.stringify(frame) + "\n");
let cursor = 0;

// Replay cases assert fields relevant to the scenario. Volatile fields such
// as client version, timestamps and the session's settings can be omitted.
function mismatch(actual, expected, path = "frame") {
  if (expected === "$WORKSPACE") return actual === workspace ? null : path;
  if (expected === "$CODEX_HOME") return actual === process.env.CODEX_HOME ? null : path;
  if (Array.isArray(expected) && (!Array.isArray(actual) || expected.length !== actual.length)) {
    return path;
  }
  if (expected !== null && typeof expected === "object") {
    if (actual === null || typeof actual !== "object") return path;
    for (const [key, value] of Object.entries(expected)) {
      const found = mismatch(actual[key], value, path + "." + key);
      if (found !== null) return found;
    }
    return null;
  }
  return actual === expected ? null : path;
}

function emitPending() {
  while (cursor < transcript.entries.length) {
    const entry = transcript.entries[cursor];
    if (entry.type === "expect_outbound") return;
    cursor++;
    if (entry.type === "runtime_exit") {
      process.exitCode = entry.status === "success" ? 0 : 1;
      input.close();
      process.stdin.destroy();
      return;
    }
    if (entry.type !== "emit_inbound" || entry.afterMs) {
      throw new Error("fake Codex requires undelayed replay entries");
    }
    const frame = { ...entry.frame };
    if (frame.id !== undefined && frame.method === undefined) {
      if (!requestIds.has(frame.id)) throw new Error("replay response has no matching request");
      frame.id = requestIds.get(frame.id);
    }
    if (frame.result?.thread) {
      frame.result = {
        ...frame.result,
        cwd: workspace,
        thread: { ...frame.result.thread, cwd: workspace },
      };
    }
    if (frame.result?.codexHome === "$CODEX_HOME") {
      frame.result = { ...frame.result, codexHome: process.env.CODEX_HOME };
    }
    send(frame);
  }
  appendFileSync(log, JSON.stringify({ event: "replay-complete", scenario: transcript.scenario }) + "\n");
}

// The adapter can refresh config and account information between replayed
// exchanges. Their replies carry no native thread or turn.
const housekeeping = new Map([
  ["config/read", { config: {}, origins: {} }],
  ["thread/name/set", {}],
  ["thread/unsubscribe", { status: "unsubscribed" }],
  ["account/read", { account: { type: "chatgpt", email: "replay@example.test", planType: "plus" }, requiresOpenaiAuth: false }],
  ["model/list", { data: [], nextCursor: null }],
  ["skills/list", { data: [] }],
  // A status check lists the hooks Codex runs from its own layers.
  ["hooks/list", { data: [] }],
  // Every app-server is handed the folder of the skills written in tern.
  ["skills/extraRoots/set", {}],
  // A reached limit has the instance's usage read again once its turn ended.
  ["account/rateLimits/read", { rateLimits: null }],
]);

for await (const line of input) {
  try {
    const actual = JSON.parse(line);
    const entry = transcript.entries[cursor];
    if (entry?.type !== "expect_outbound" || entry.frame.method !== actual.method) {
      if (housekeeping.has(actual.method) && actual.id !== undefined) {
        send({ id: actual.id, result: housekeeping.get(actual.method) });
        continue;
      }
      throw new Error("expected " + (entry?.label ?? "end of replay") + ", got " + actual.method);
    }
    const { id, ...expected } = entry.frame;
    const field = mismatch(actual, expected);
    if (field !== null || (id === undefined) !== (actual.id === undefined)) {
      throw new Error("outbound frame does not match " + entry.label + " at " + (field ?? "frame.id"));
    }
    if (id !== undefined) {
      if (entry.frame.method !== undefined) {
        requestIds.set(id, actual.id);
      } else if (id !== actual.id) {
        throw new Error("outbound response changed the server's request ID");
      }
    }
    cursor++;
    emitPending();
  } catch (error) {
    appendFileSync(log, JSON.stringify({ event: "replay-error", detail: error.message }) + "\n");
    console.error(error.message);
    process.exitCode = 1;
    input.close();
    process.stdin.destroy();
    break;
  }
}

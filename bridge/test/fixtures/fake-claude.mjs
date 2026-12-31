// A stand-in for Claude Code that speaks the stream-json control protocol the Claude agent SDK
// drives, enough for the Claude adapter's pipe tests. It never reaches a model.
//
// - `--version` prints a version, as the provider's probe asks.
// - `--session-id <id>` or `--resume <id>` names the session it reports, as Claude Code does.
// - FAKE_CLAUDE_EXIT=<code>: writes to stderr and exits with that code before any output.
// - A prompt whose text contains "ask" asks the host's canUseTool about a Bash call first, and
//   the reply says what the host decided.
// - A prompt whose text contains "which folder" gets the folder it runs in, and one that contains
//   "never finish" a first message and then nothing, until the host interrupts it
//   (scripts/installed-app).
// - `fake-usage.json` in its Claude home (CLAUDE_CONFIG_DIR, or .claude in HOME): the account and
//   usage limits of that home's sign-in, `{ email, rateLimits, hold, exit }`. With `hold` the usage
//   comes once the home has a file `release`, and with `exit` it exits instead. What it does is a
//   line each in `fake-log` there: `start`, `answered` with the usage, and `end` as it exits on its
//   own. Its process id is in `fake-pid` before that.
import { randomUUID } from "node:crypto";
import * as Fs from "node:fs";
import * as Path from "node:path";
import * as Readline from "node:readline";

if (process.argv.includes("--version")) {
  process.stdout.write("2.1.999 (Claude Code)\n");
  process.exit(0);
}

const argument = (name) => {
  const index = process.argv.indexOf(name);
  return index < 0 ? undefined : process.argv[index + 1];
};
const sessionId =
  argument("--session-id") ?? argument("--resume") ?? "00000000-0000-4000-8000-000000000001";
const write = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);

if (process.env.FAKE_CLAUDE_EXIT !== undefined) {
  process.stderr.write("fake claude: refusing to start\n");
  process.exit(Number(process.env.FAKE_CLAUDE_EXIT));
}

const home = process.env.CLAUDE_CONFIG_DIR ?? Path.join(process.env.HOME ?? "", ".claude");
const usageFile = Path.join(home, "fake-usage.json");
const usage = Fs.existsSync(usageFile) ? JSON.parse(Fs.readFileSync(usageFile, "utf8")) : undefined;
const log = (line) => usage && Fs.appendFileSync(Path.join(home, "fake-log"), `${line}\n`);
if (usage) Fs.writeFileSync(Path.join(home, "fake-pid"), `${process.pid}`);
log("start");

let nextRequest = 0;
const waiting = new Map();
const ask = (request) =>
  new Promise((resolve) => {
    const requestId = `fake-${++nextRequest}`;
    waiting.set(requestId, resolve);
    write({ type: "control_request", request_id: requestId, request });
  });

const answer = (requestId, response) =>
  write({ type: "control_response", response: { subtype: "success", request_id: requestId, response } });

const say = (text) =>
  write({
    type: "assistant",
    session_id: sessionId,
    uuid: randomUUID(),
    parent_tool_use_id: null,
    message: { role: "assistant", model: "fake-model", content: [{ type: "text", text }] },
  });

async function run(text) {
  write({
    type: "system",
    subtype: "init",
    session_id: sessionId,
    uuid: randomUUID(),
    model: "fake-model",
    tools: ["Bash"],
    cwd: process.cwd(),
  });
  if (text.includes("never finish")) return say("working on it");
  let reply = text.includes("which folder") ? `folder: ${process.cwd()}` : `echo: ${text}`;
  if (text.includes("ask")) {
    const decision = await ask({
      subtype: "can_use_tool",
      tool_name: "Bash",
      input: { command: "ls" },
      tool_use_id: "toolu_fake",
    });
    reply = `decision: ${decision.behavior}`;
  }
  say(reply);
  write({
    type: "result",
    subtype: "success",
    session_id: sessionId,
    uuid: randomUUID(),
    is_error: false,
    result: reply,
    num_turns: 1,
    duration_ms: 1,
    duration_api_ms: 0,
    total_cost_usd: 0,
    usage: { input_tokens: 0, output_tokens: 0 },
    permission_denials: [],
  });
}

const lines = Readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  if (line.trim() === "") return;
  const message = JSON.parse(line);
  if (message.type === "control_response") {
    const resolve = waiting.get(message.response.request_id);
    waiting.delete(message.response.request_id);
    resolve?.(message.response.response ?? {});
    return;
  }
  if (message.type === "control_request") {
    const { subtype } = message.request;
    if (subtype === "initialize") {
      answer(message.request_id, {
        commands: [{ name: "fake", description: "A fake command", argumentHint: "" }],
        models: [{ value: "fake-model", displayName: "Fake", description: "A fake model" }],
        account: { email: usage?.email ?? "fake@example.invalid", subscriptionType: "fake" },
        output_style: "default",
        available_output_styles: ["default"],
      });
    } else if (subtype === "get_usage" && usage) {
      if (usage.exit) process.exit(0);
      const tell = () => {
        if (usage.hold && !Fs.existsSync(Path.join(home, "release"))) {
          setTimeout(tell, 20);
          return;
        }
        answer(message.request_id, { rate_limits_available: true, rate_limits: usage.rateLimits });
        log("answered");
      };
      tell();
    } else if (subtype === "set_model") {
      answer(message.request_id, {});
    } else if (subtype === "mcp_set_servers") {
      answer(message.request_id, { added: [], removed: [], errors: {} });
    } else if (subtype === "mcp_status") {
      answer(message.request_id, { mcpServers: [] });
    } else if (subtype === "rename_session") {
      answer(message.request_id, { renamed: message.request.title });
    } else {
      answer(message.request_id, {});
    }
    return;
  }
  if (message.type === "user") {
    const content = message.message.content;
    const text = typeof content === "string" ? content : content.map((block) => block.text ?? "").join("");
    void run(text);
  }
});
lines.on("close", () => {
  log("end");
  process.exit(0);
});

// A stand-in for the Claude Code CLI for the differential harnesses: it speaks the
// stream-json protocol the Claude Agent SDK drives (`--input-format stream-json`, control
// requests on stdin, SDK messages on stdout), so upstream's Claude adapter runs on it as on the
// real CLI, and no model runs. Each prompt picks a script by a word in it:
//
// - `BG-WAKE`: starts a background command and ends the turn (STARTED); the command finishes a
//   moment later, and the CLI reports it and starts a turn of its own, as Claude Code does when
//   a background task ends, in which the agent calls the thread's `link_pull_request` tool
//   with the credential it was handed, then answers WAKE_DONE.
// - `BG-HOLD`: starts a background build that runs until the process ends, and ends the turn.
// - `BG-TIMER`: the same with `sleep 3600`, a timer upstream's adapter marks the agent waits on.
// - `LIMIT`: fails the turn on Claude's usage limit (an API error with status 429).
// - `HOLD-LIMIT`: the same once the file `FAKE_CLAUDE_RELEASE` names exists, which it takes
//   away, so a harness can queue a message behind the turn first.
// - `SLOW`: starts answering and ends only when interrupted, as a long turn Stop ends.
// - `SUBAGENT`: runs a subagent through the `Agent` tool, which replies in its own thread and
//   reports back, then answers. `HOLD-SUBAGENT` leaves the subagent running until an interrupt
//   stops it and ends the turn.
// - `DELEGATE`: delegates `SLOW child task` through the thread's `delegate_task` tool, reads it
//   with `task_status`, delegates it again with the same `clientRequestId` (a retry), records
//   each answer, then keeps its turn running as `SLOW` does, so the parent run stays active.
// - `DELEGATE-WAKE`: delegates `LATER child task` and ends the turn (DELEGATED). The child
//   answers CHILD_DONE two seconds later, and the task's completion wakes this thread.
// - `DELEGATE-WAIT`: the same with `mode: "wait"`, so the call returns the child's result.
// - `DELEGATE-CANCEL`: delegates `SLOW child task`, waits until its turn runs, cancels it with
//   `task_cancel`, waits until the task has ended, and ends the turn.
// - `LATER`: answers CHILD_DONE after two seconds.
// - a delegated task's wake (`Delegated task <id> ...`): reads the task with `task_status`,
//   then answers ACK.
// - `RATE <percent>`: reports the session window's use in a `rate_limit_event`, as the CLI does
//   before it answers, then answers OK.
//
// `LIMIT` and `RATE` record when they reported, in milliseconds since the epoch.
// - an empty prompt, which the SDK sends to resume a turn the CLI was told to pick up
//   (`CLAUDE_CODE_RESUME_INTERRUPTED_TURN`): answers RESUMED.
// - anything else: answers OK.
//
// Every prompt and tool answer is a line of JSON in the file `FAKE_CLAUDE_LOG` names, which the
// command that runs it sets. With `FAKE_CLAUDE_USAGE` set, `get_usage` (the usage probe) answers
// with the session window's use the JSON file it names holds (`{ "fiveHour": 10 }`).

import * as Fs from "node:fs";
import * as Readline from "node:readline";
import { createHash, randomUUID } from "node:crypto";

const args = process.argv.slice(2);
if (args.includes("--version") || args.includes("-v")) {
  process.stdout.write("2.1.281 (Claude Code)\n");
  process.exit(0);
}

const LOG = process.env.FAKE_CLAUDE_LOG;
const USAGE = process.env.FAKE_CLAUDE_USAGE;
/** When the session window resets: fixed, so every report of it agrees. */
const RESETS_AT = "2099-01-01T00:00:00.000Z";
const record = (entry) => {
  if (LOG !== undefined) Fs.appendFileSync(LOG, `${JSON.stringify(entry)}\n`);
};

/** An option's value, given as `--name value` or `--name=value`. */
const option = (name) => {
  const index = args.indexOf(name);
  if (index !== -1) return args[index + 1];
  return args.find((arg) => arg.startsWith(`${name}=`))?.slice(name.length + 1);
};
const sessionId = option("--session-id") ?? option("--resume") ?? randomUUID();
const model = option("--model") ?? "claude-sonnet-4-6";

/** The thread's tool server, from `--mcp-config` (JSON, or a file holding it), or as the SDK
 * sets the session's servers (`mcp_set_servers`). */
let toolServer = (() => {
  const configs = [];
  args.forEach((arg, index) => {
    if (arg === "--mcp-config") configs.push(args[index + 1]);
  });
  for (const config of configs) {
    try {
      const text = config.trim().startsWith("{") ? config : Fs.readFileSync(config, "utf8");
      const server = JSON.parse(text)?.mcpServers?.["t3-code"];
      if (server?.url !== undefined) return server;
    } catch {}
  }
  return undefined;
})();

const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
const base = () => ({ session_id: sessionId, uuid: randomUUID() });

const init = () =>
  send({
    type: "system",
    subtype: "init",
    agents: [],
    apiKeySource: "none",
    claude_code_version: "2.1.281",
    cwd: process.cwd(),
    tools: [],
    mcp_servers: [],
    model,
    permissionMode: "bypassPermissions",
    slash_commands: [],
    output_style: "default",
    skills: [],
    plugins: [],
    fast_mode_state: "off",
    ...base(),
  });

let messages = 0;
const assistant = (content) => {
  messages += 1;
  send({
    type: "assistant",
    message: {
      model,
      id: `msg_fake_${messages}`,
      type: "message",
      role: "assistant",
      content,
      stop_reason: null,
      stop_sequence: null,
      usage: { input_tokens: 1, output_tokens: 1 },
    },
    parent_tool_use_id: null,
    ...base(),
  });
};

const toolResult = (toolUseId, content, extra = {}) =>
  send({
    type: "user",
    message: {
      role: "user",
      content: [{ tool_use_id: toolUseId, type: "tool_result", content, is_error: false }],
    },
    parent_tool_use_id: null,
    ...base(),
    ...extra,
  });

const result = (text, extra = {}) =>
  send({
    type: "result",
    subtype: "success",
    is_error: false,
    duration_ms: 10,
    duration_api_ms: 10,
    num_turns: 1,
    result: text,
    stop_reason: "end_turn",
    total_cost_usd: 0,
    usage: { input_tokens: 1, output_tokens: 1 },
    modelUsage: {},
    permission_denials: [],
    terminal_reason: "completed",
    ...extra,
    ...base(),
  });

/**
 * Lets the server record that the turn runs before a delegation tool writes to the thread: either
 * may land first otherwise, and a delegated task records the turn it came from.
 */
const turnRecorded = () => new Promise((resolve) => setTimeout(resolve, 300));

/** `initialize`, then `tools/call`: the tool's answer, or what refused it. */
const callTool = async (name, toolArgs) => {
  if (toolServer === undefined) return { error: "no tool server" };
  const headers = {
    ...(toolServer.headers ?? {}),
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
  };
  const answerOf = async (response) => {
    const text = await response.text();
    if (!(response.headers.get("content-type") ?? "").includes("text/event-stream")) {
      return text.length === 0 ? undefined : JSON.parse(text);
    }
    const data = text
      .split("\n")
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).trim())
      .find((line) => line.length > 0);
    return data === undefined ? undefined : JSON.parse(data);
  };
  const post = (body, extra = {}) =>
    fetch(toolServer.url, {
      method: "POST",
      headers: { ...headers, ...extra },
      body: JSON.stringify(body),
    });
  try {
    const initialized = await post({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-06-18",
        capabilities: {},
        clientInfo: { name: "fake-claude", version: "1.0.0" },
      },
    });
    if (initialized.status !== 200) return { status: initialized.status };
    await answerOf(initialized);
    const session = initialized.headers.get("mcp-session-id");
    const extra = {
      "mcp-protocol-version": "2025-06-18",
      ...(session === null ? {} : { "mcp-session-id": session }),
    };
    await post({ jsonrpc: "2.0", method: "notifications/initialized" }, extra).then((r) => r.text());
    const called = await post(
      { jsonrpc: "2.0", id: 2, method: "tools/call", params: { name, arguments: toolArgs } },
      extra,
    );
    if (called.status !== 200) return { status: called.status };
    const answer = await answerOf(called);
    if (answer?.error !== undefined) return { error: answer.error.message };
    return {
      isError: answer?.result?.isError === true,
      text: (answer?.result?.content ?? []).map((block) => block?.text ?? "").join("\n"),
    };
  } catch (error) {
    return { error: String(error) };
  }
};

let tasks = 0;
/** Starts a background command in the turn under way: the tool call, the task, its result. */
const startBackground = (name, description, command) => {
  tasks += 1;
  const taskId = `b${name}${tasks}`;
  const toolUseId = `toolu_fake_${tasks}`;
  assistant([
    {
      type: "tool_use",
      id: toolUseId,
      name: "Bash",
      input: { command, description, run_in_background: true },
    },
  ]);
  send({
    type: "system",
    subtype: "background_tasks_changed",
    tasks: [{ task_id: taskId, task_type: "local_bash", description }],
    ...base(),
  });
  send({
    type: "system",
    subtype: "task_started",
    task_id: taskId,
    tool_use_id: toolUseId,
    description,
    is_backgrounded: true,
    task_type: "local_bash",
    ...base(),
  });
  toolResult(
    toolUseId,
    `Command running in background with ID: ${taskId}. You will be notified when it completes.`,
    {
      tool_use_result: {
        stdout: "",
        stderr: "",
        interrupted: false,
        isImage: false,
        noOutputExpected: false,
        backgroundTaskId: taskId,
      },
    },
  );
  return { taskId, toolUseId };
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits until the file `FAKE_CLAUDE_RELEASE` names exists, then takes it away. */
const released = async () => {
  const release = process.env.FAKE_CLAUDE_RELEASE;
  if (release === undefined) throw new Error("HOLD-LIMIT needs FAKE_CLAUDE_RELEASE");
  while (!Fs.existsSync(release)) await sleep(20);
  Fs.rmSync(release, { force: true });
};

/** The background command finished: Claude reports it and wakes the agent for it. */
const wake = async ({ taskId, toolUseId }, description) => {
  send({ type: "system", subtype: "background_tasks_changed", tasks: [], ...base() });
  send({
    type: "system",
    subtype: "task_updated",
    task_id: taskId,
    patch: { status: "completed", end_time: Date.now() },
    ...base(),
  });
  send({
    type: "system",
    subtype: "task_notification",
    task_id: taskId,
    tool_use_id: toolUseId,
    status: "completed",
    output_file: `/tmp/fake-claude/${taskId}.output`,
    summary: `Background command "${description}" completed (exit code 0)`,
    ...base(),
  });
  init();
  // The model takes a moment before it calls a tool.
  await sleep(1500);
  const toolUseId2 = `toolu_fake_link_${taskId}`;
  const toolArgs = { url: "https://github.com/acme/demo/pull/7" };
  // The tool runs before the call is reported, so the link the tool writes and the call's items,
  // which the server writes as it reads them, land in one order in either server.
  const answer = await callTool("link_pull_request", toolArgs);
  assistant([
    { type: "tool_use", id: toolUseId2, name: "mcp__t3-code__link_pull_request", input: toolArgs },
  ]);
  record({ event: "tool", tool: "link_pull_request", answer });
  toolResult(toolUseId2, answer.text ?? answer.error ?? String(answer.status));
  assistant([{ type: "text", text: "WAKE_DONE" }]);
  result("WAKE_DONE", { origin: { kind: "task-notification" } });
};

const promptText = (message) => {
  const content = message?.message?.content;
  if (typeof content === "string") return content;
  return (Array.isArray(content) ? content : [])
    .map((block) => (block?.type === "text" ? block.text : ""))
    .join("\n");
};

/** The turn `SLOW` or `HOLD-SUBAGENT` leaves running until an interrupt ends it. */
let slow;

/** Runs a subagent through the `Agent` tool in the turn under way: the call, its task, the
 * subagent's reply in its own thread. Its result is the caller's to send. Its ids follow the
 * prompt, so they differ from turn to turn and from one CLI process to the next, as Claude's
 * do, and both servers derive the same child thread from them. */
const startSubagent = (text) => {
  const key = createHash("sha256").update(text).digest("hex").slice(0, 12);
  const taskId = `agent-task-${key}`;
  const toolUseId = `toolu_fake_agent_${key}`;
  const prompt = "Survey the repository";
  assistant([
    {
      type: "tool_use",
      id: toolUseId,
      name: "Agent",
      input: { description: "Survey", prompt, subagent_type: "general-purpose" },
    },
  ]);
  send({
    type: "system",
    subtype: "task_started",
    task_id: taskId,
    tool_use_id: toolUseId,
    task_type: "local_agent",
    description: "Survey",
    prompt,
    ...base(),
  });
  messages += 1;
  send({
    type: "assistant",
    message: {
      model,
      id: `msg_fake_${messages}`,
      type: "message",
      role: "assistant",
      content: [{ type: "text", text: "Found three files." }],
      stop_reason: null,
      stop_sequence: null,
      usage: { input_tokens: 1, output_tokens: 1 },
    },
    parent_tool_use_id: toolUseId,
    ...base(),
  });
  return { taskId, toolUseId };
};

const turn = async (message) => {
  const text = promptText(message);
  const content = message?.message?.content;
  if (Array.isArray(content) && content.length === 0) {
    record({
      event: "resume",
      interrupted: process.env.CLAUDE_CODE_RESUME_INTERRUPTED_TURN ?? null,
      reason: process.env.CLAUDE_CODE_RESUME_REASON ?? null,
      resumed: option("--resume") !== undefined,
    });
    init();
    assistant([{ type: "text", text: "RESUMED" }]);
    result("RESUMED");
    return;
  }
  record({ event: "prompt", text });
  init();
  if (text.includes("HOLD-LIMIT")) await released();
  if (text.includes("LIMIT")) {
    record({ event: "limit", at: Date.now() });
    result("API Error: 429 Rate limit reached.", {
      is_error: true,
      api_error_status: 429,
      stop_reason: null,
      terminal_reason: "api_error",
    });
    return;
  }
  const rate = /RATE (\d+)/.exec(text);
  if (rate !== null) {
    record({ event: "rate", at: Date.now() });
    send({
      type: "rate_limit_event",
      rate_limit_info: {
        status: "allowed",
        rateLimitType: "five_hour",
        utilization: Number(rate[1]) / 100,
        resetsAt: Date.parse(RESETS_AT) / 1000,
      },
      ...base(),
    });
    assistant([{ type: "text", text: "OK" }]);
    result("OK");
    return;
  }
  if (text.includes("SUBAGENT")) {
    const task = startSubagent(text);
    if (text.includes("HOLD-SUBAGENT")) {
      slow = () => {
        send({
          type: "system",
          subtype: "task_notification",
          task_id: task.taskId,
          tool_use_id: task.toolUseId,
          status: "stopped",
          summary: "Stopped",
          ...base(),
        });
        result("", {
          subtype: "error_during_execution",
          is_error: true,
          errors: [],
          stop_reason: null,
          terminal_reason: "aborted_streaming",
        });
      };
      return;
    }
    toolResult(task.toolUseId, [{ type: "text", text: "Found three files." }]);
    assistant([{ type: "text", text: "Surveyed." }]);
    result("Surveyed.", { num_turns: 2 });
    return;
  }
  const wakeTask = /^Delegated task (\S+)/.exec(text);
  if (wakeTask !== null) {
    const answer = await callTool("task_status", { taskId: wakeTask[1] });
    record({ event: "tool", tool: "task_status", answer });
    assistant([{ type: "text", text: "ACK" }]);
    result("ACK");
    return;
  }
  if (text.includes("DELEGATE-WAKE") || text.includes("DELEGATE-WAIT")) {
    const wait = text.includes("DELEGATE-WAIT");
    await turnRecorded();
    const answer = await callTool("delegate_task", {
      task: "Work on the child task. LATER",
      title: "Child",
      clientRequestId: wait ? "delegate-wait" : "delegate-wake",
      ...(wait ? { mode: "wait", timeoutMs: 30000 } : {}),
    });
    record({ event: "tool", tool: "delegate_task", answer });
    assistant([{ type: "text", text: "DELEGATED" }]);
    result("DELEGATED");
    return;
  }
  if (text.includes("DELEGATE-CANCEL")) {
    const delegation = { task: "Work on the child task. SLOW", title: "Child", clientRequestId: "delegate-cancel" };
    await turnRecorded();
    const delegated = await callTool("delegate_task", delegation);
    record({ event: "tool", tool: "delegate_task", answer: delegated });
    const taskId = JSON.parse(delegated.text ?? "{}").taskId;
    // The child's turn runs, and its CLI holds it, before the cancel stops it.
    for (let tries = 0; tries < 200; tries += 1) {
      const status = await callTool("task_status", { taskId });
      if (JSON.parse(status.text ?? "{}").status === "running") break;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
    const cancelled = await callTool("task_cancel", { taskId, clientRequestId: "cancel-1" });
    record({ event: "tool", tool: "task_cancel", answer: cancelled });
    // The task ends with the run the cancel stopped before the turn does, so the parent's thread
    // records its result at the same place in both servers.
    let ended;
    for (let tries = 0; tries < 200; tries += 1) {
      ended = await callTool("task_status", { taskId });
      if (!["pending", "running", "waiting"].includes(JSON.parse(ended.text ?? "{}").status)) break;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    record({ event: "tool", tool: "task_status", answer: ended });
    assistant([{ type: "text", text: "CANCELLED" }]);
    result("CANCELLED");
    return;
  }
  if (text.includes("LATER")) {
    await new Promise((resolve) => setTimeout(resolve, 2000));
    assistant([{ type: "text", text: "CHILD_DONE" }]);
    result("CHILD_DONE");
    return;
  }
  if (text.includes("DELEGATE")) {
    const delegation = { task: "Work on the child task. SLOW", title: "Child", clientRequestId: "delegate-1" };
    const tool = async (name, toolArgs) => {
      const answer = await callTool(name, toolArgs);
      record({ event: "tool", tool: name, answer });
      return answer;
    };
    await turnRecorded();
    const delegated = await tool("delegate_task", delegation);
    const taskId = (() => {
      try {
        return JSON.parse(delegated.text ?? "{}").taskId;
      } catch {
        return undefined;
      }
    })();
    await tool("task_status", { taskId: taskId ?? "missing" });
    await tool("delegate_task", delegation);
    assistant([{ type: "text", text: "DELEGATED" }]);
    slow = () =>
      result("", {
        subtype: "error_during_execution",
        is_error: true,
        errors: [],
        stop_reason: null,
        terminal_reason: "aborted_streaming",
      });
    return;
  }
  if (text.includes("SLOW")) {
    assistant([{ type: "text", text: "WORKING" }]);
    slow = () =>
      result("", {
        subtype: "error_during_execution",
        is_error: true,
        errors: [],
        stop_reason: null,
        terminal_reason: "aborted_streaming",
      });
    return;
  }
  if (text.includes("BG-WAKE")) {
    const description = "Background sleep test";
    const task = startBackground("wake", description, "sleep 1 && echo BG_DONE");
    assistant([{ type: "text", text: "STARTED" }]);
    result("STARTED", { num_turns: 2 });
    setTimeout(() => void wake(task, description), 1500);
    return;
  }
  if (text.includes("BG-HOLD")) {
    startBackground("hold", "Long build", "npm run build");
    assistant([{ type: "text", text: "STARTED" }]);
    result("STARTED", { num_turns: 2 });
    return;
  }
  if (text.includes("BG-TIMER")) {
    startBackground("timer", "Wait an hour", "sleep 3600");
    assistant([{ type: "text", text: "STARTED" }]);
    result("STARTED", { num_turns: 2 });
    return;
  }
  assistant([{ type: "text", text: "OK" }]);
  result("OK");
};

const respond = (request, response = {}) =>
  send({
    type: "control_response",
    response: { subtype: "success", request_id: request.request_id, response },
  });

const control = (request) => {
  switch (request.request?.subtype) {
    case "initialize":
      return respond(request, {
        commands: [],
        agents: [],
        output_style: "default",
        available_output_styles: ["default"],
        models: [{ value: "default", displayName: "Default", description: "The default model" }],
        account: {},
      });
    case "mcp_status":
      return respond(request, { mcpServers: [] });
    case "get_usage": {
      if (USAGE === undefined) return respond(request);
      const { fiveHour } = JSON.parse(Fs.readFileSync(USAGE, "utf8"));
      return respond(request, {
        rate_limits_available: true,
        rate_limits: { five_hour: { utilization: fiveHour, resets_at: RESETS_AT } },
      });
    }
    case "interrupt": {
      // The turn's end goes out before the answer: a server closes the query once the
      // interrupt is answered, so a result sent after it reached it or not by its speed.
      const end = slow;
      slow = undefined;
      end?.();
      respond(request);
      return;
    }
    case "mcp_set_servers": {
      const servers = request.request.servers ?? {};
      if (servers["t3-code"]?.url !== undefined) toolServer = servers["t3-code"];
      return respond(request, { added: Object.keys(servers), removed: [], errors: {} });
    }
    default:
      return respond(request);
  }
};

const lines = Readline.createInterface({ input: process.stdin });
lines.on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.type === "control_request") control(message);
  else if (message.type === "user") void turn(message);
});
lines.on("close", () => process.exit(0));

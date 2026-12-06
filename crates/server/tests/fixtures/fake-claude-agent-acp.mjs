// A stand-in for Claude Agent's ACP server (claude-agent-acp on ACP v2) for the own_subagents
// differential: each prompt runs one native subagent through the `Agent` tool, as Claude does.
// A prompt that says HOLD-SUBAGENT leaves its subagent running until the turn is cancelled. Session ids
// follow the session's folder, so both servers derive the same child thread ids. A session is
// resumed by its id after a restart (own_restart_note).
import * as Readline from "node:readline";
import * as Path from "node:path";
import * as Fs from "node:fs";

// What went in and out, in the scratch home, for reading a run that went wrong.
const LOG = Path.join(process.env.HOME ?? ".", `fake-claude-agent-acp-${process.pid}.log`);
const log = (direction, line) => Fs.appendFileSync(LOG, `${direction} ${line}\n`);

const FRAME_DELAY_MS = 15;
const sessions = new Map();
let created = 0;

const send = (message) => {
  const line = JSON.stringify({ jsonrpc: "2.0", ...message });
  log(">", line);
  process.stdout.write(`${line}\n`);
};
const update = (sessionId, sessionUpdate) =>
  send({ method: "session/update", params: { sessionId, update: sessionUpdate } });
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function play(sessionId, ordinal, text) {
  const session = sessions.get(sessionId);
  const frames = [];
  const agent = `agent-${sessionId}-${ordinal}`;
  const child = `${sessionId}-child-${ordinal}`;
  const waits = text.includes("HOLD-SUBAGENT");
  frames.push(() =>
    update(sessionId, {
      sessionUpdate: "agent_message_chunk",
      messageId: `reply-${ordinal}-a`,
      content: { type: "text", text: "Asking a subagent." },
    }),
  );
  frames.push(() =>
    update(sessionId, {
      sessionUpdate: "tool_call_update",
      toolCallId: agent,
      name: "Agent",
      title: "Survey",
      kind: "think",
      status: "in_progress",
      rawInput: { prompt: "Survey the repository", description: "Survey" },
    }),
  );
  frames.push(() =>
    update(sessionId, {
      sessionUpdate: "subagent_update",
      sessionId: child,
      state: { state: "running" },
    }),
  );
  frames.push(() =>
    update(child, {
      sessionUpdate: "session_message",
      messageId: agent,
      senderSessionId: sessionId,
      recipientSessionId: child,
      content: [{ type: "text", text: "Survey the repository" }],
    }),
  );
  frames.push(() =>
    update(child, {
      sessionUpdate: "agent_message_chunk",
      messageId: `child-reply-${ordinal}`,
      content: { type: "text", text: "Found three files." },
    }),
  );
  if (!waits) {
    frames.push(() =>
      update(child, { sessionUpdate: "state_update", state: "idle", stopReason: "end_turn" }),
    );
    frames.push(() =>
      update(sessionId, {
        sessionUpdate: "subagent_update",
        sessionId: child,
        state: { state: "idle", stopReason: "end_turn" },
      }),
    );
    // The turn's one reply is the one before the subagent. A second would close the first, which
    // the turn's end writes again as an answer; when a busy server reads the second reply and the
    // end in one millisecond, that write changes nothing and its node is not written, so whether
    // it is depended on the server's speed.
    frames.push(() =>
      update(sessionId, {
        sessionUpdate: "tool_call_update",
        toolCallId: agent,
        status: "completed",
        rawOutput: "Found three files.",
      }),
    );
  }
  for (const frame of frames) {
    await sleep(FRAME_DELAY_MS);
    if (session.cancelled) break;
    frame();
  }
  if (waits && !session.cancelled) await new Promise((resolve) => (session.cancel = resolve));
  await sleep(FRAME_DELAY_MS);
  if (session.cancelled) {
    update(sessionId, {
      sessionUpdate: "subagent_update",
      sessionId: child,
      state: { state: "idle", stopReason: "cancelled" },
    });
    update(sessionId, { sessionUpdate: "state_update", state: "idle", stopReason: "cancelled" });
  } else {
    update(sessionId, { sessionUpdate: "state_update", state: "idle", stopReason: "end_turn" });
  }
  session.cancelled = false;
  session.cancel = undefined;
}

async function handle(message) {
  const params = message.params ?? {};
  switch (message.method) {
    case "initialize":
      return {
        protocolVersion: 2,
        info: { name: "@agentclientprotocol/claude-agent-acp", version: "0.90.0" },
        capabilities: { session: {} },
        authMethods: [],
      };
    case "session/new": {
      created += 1;
      const cwd = typeof params.cwd === "string" ? params.cwd : process.cwd();
      const sessionId = `session-${Path.basename(cwd)}-${created}`;
      sessions.set(sessionId, { prompts: 0, cancelled: false, cancel: undefined });
      return { sessionId };
    }
    // A server that restarted takes its session up again. Its turns count on from 100, so their
    // native ids never meet those of the turns before the restart.
    case "session/resume":
    case "session/load": {
      const sessionId = String(params.sessionId);
      if (!sessions.has(sessionId)) {
        sessions.set(sessionId, { prompts: 100, cancelled: false, cancel: undefined });
      }
      return {};
    }
    case "session/prompt": {
      const sessionId = String(params.sessionId);
      const session = sessions.get(sessionId);
      if (session === undefined) throw new Error(`Unknown session ${sessionId}`);
      session.prompts += 1;
      const ordinal = session.prompts;
      const blocks = Array.isArray(params.prompt) ? params.prompt : [];
      const text = blocks.map((block) => (block?.type === "text" ? block.text : "")).join("\n");
      update(sessionId, {
        sessionUpdate: "user_message",
        messageId: `user-${ordinal}`,
        content: [{ type: "text", text }],
      });
      setTimeout(() => {
        update(sessionId, { sessionUpdate: "state_update", state: "running" });
        void play(sessionId, ordinal, text);
      }, FRAME_DELAY_MS);
      return { messageId: `user-${ordinal}` };
    }
    case "session/cancel": {
      const session = sessions.get(String(params.sessionId));
      if (session !== undefined) {
        session.cancelled = true;
        session.cancel?.();
      }
      return {};
    }
    case "session/close":
      sessions.delete(String(params.sessionId));
      return {};
    default:
      return {};
  }
}

const input = Readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
input.on("line", (line) => {
  if (line.trim().length === 0) return;
  log("<", line);
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method === undefined) return;
  if (message.id === undefined || message.id === null) {
    if (message.method === "session/cancel") void handle(message);
    return;
  }
  handle(message).then(
    (result) => send({ id: message.id, result }),
    (error) => send({ id: message.id, error: { code: -32603, message: error.message } }),
  );
});

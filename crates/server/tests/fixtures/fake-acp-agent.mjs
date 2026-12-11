// A stand-in for an ACP agent on ACP v1, under a command name upstream gives no flavor of its
// own, so both servers run it on their generic ACP path (own mode on its Rust adapter). No model
// runs.
//
// - Each prompt is a line of JSON in the file `FAKE_ACP_LOG` names, when it is set: the session,
//   the prompt's blocks with an image's bytes reduced to their length, and its text.
// - With `MCP_PROBE_LOG` set, it records the MCP servers each session opens or loads with and,
//   as an agent's client would, asks the thread's tool server for its tools with the credential
//   it was handed, as a session opens and on each prompt (`own_mcp_sessions`).
// - A prompt that says HOLD holds its turn, saying nothing, until the client cancels it, as Stop
//   does; any other answers once and ends. One reply a turn, as docs/ci.md says why.
//
// Session ids follow the session's folder, so both servers store the same ones.
import * as Readline from "node:readline";
import * as Fs from "node:fs";
import * as Path from "node:path";

const PROMPT_LOG = process.env.FAKE_ACP_LOG;
const PROBE_LOG = process.env.MCP_PROBE_LOG;
const append = (file, entry) => Fs.appendFileSync(file, `${JSON.stringify(entry)}\n`);

const sessions = new Map();
let created = 0;

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const update = (sessionId, sessionUpdate) =>
  send({ method: "session/update", params: { sessionId, update: sessionUpdate } });

/** The tool server's endpoint and credential, from an HTTP entry or the stdio bridge's env. */
const toolServer = (servers) => {
  const server = (Array.isArray(servers) ? servers : []).find((entry) => entry?.name === "t3-code");
  if (server === undefined) return undefined;
  const pairs = server.url !== undefined ? server.headers : server.env;
  const value = (name) => (pairs ?? []).find((pair) => pair.name === name)?.value;
  return server.url !== undefined
    ? { endpoint: server.url, authorization: value("Authorization") }
    : { endpoint: value("T3_ACP_MCP_ENDPOINT"), authorization: value("T3_ACP_MCP_AUTHORIZATION") };
};

/** A JSON-RPC answer from a JSON or an event stream body. */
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

/** `initialize`, then `tools/list`: the tool names, or the status or error that refused them. */
const listTools = async ({ endpoint, authorization }) => {
  const headers = {
    authorization,
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
  };
  const post = (body, extra = {}) =>
    fetch(endpoint, { method: "POST", headers: { ...headers, ...extra }, body: JSON.stringify(body) });
  try {
    const initialized = await post({
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-06-18",
        capabilities: {},
        clientInfo: { name: "fake-acp-agent", version: "1.0.0" },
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
    const listed = await post({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }, extra);
    if (listed.status !== 200) return { status: listed.status };
    const answer = await answerOf(listed);
    if (answer?.error !== undefined) return { error: answer.error.message };
    const read = await post({
      jsonrpc: "2.0", id: 3, method: "tools/call",
      params: { name: "t3_thread_list", arguments: { limit: 1 } },
    }, extra);
    const listing = read.ok ? (await answerOf(read))?.result?.structuredContent : undefined;
    if (session !== null) {
      await fetch(endpoint, { method: "DELETE", headers: { ...headers, ...extra } }).then((r) => r.text());
    }
    return {
      tools: (answer?.result?.tools ?? []).map((tool) => tool.name).sort(),
      currentThreadId: listing?.currentThreadId,
    };
  } catch (error) {
    return { error: String(error) };
  }
};

const probe = async (event, sessionId) => {
  if (PROBE_LOG === undefined) return;
  const server = sessions.get(sessionId)?.server;
  append(PROBE_LOG, {
    event,
    sessionId,
    hasToolServer: server !== undefined,
    ...(server === undefined ? {} : await listTools(server)),
  });
};

const open = async (event, sessionId, params) => {
  const known = sessions.get(sessionId);
  sessions.set(sessionId, {
    prompts: known?.prompts ?? (event === "session/new" ? 0 : 100),
    server: toolServer(params.mcpServers),
    cancel: undefined,
  });
  await probe(event, sessionId);
};

async function handle(message) {
  const params = message.params ?? {};
  switch (message.method) {
    case "initialize":
      return {
        protocolVersion: 1,
        agentCapabilities: {
          loadSession: true,
          promptCapabilities: { image: true, audio: false, embeddedContext: true },
          mcpCapabilities: { http: true, sse: false },
        },
        authMethods: [],
        agentInfo: { name: "fake-acp-agent", version: "1.0.0" },
      };
    case "session/new": {
      created += 1;
      const cwd = typeof params.cwd === "string" ? params.cwd : process.cwd();
      const sessionId = `session-${Path.basename(cwd)}-${created}`;
      await open("session/new", sessionId, params);
      return { sessionId };
    }
    case "session/load": {
      const sessionId = String(params.sessionId);
      await open(message.method, sessionId, params);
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
      if (PROMPT_LOG !== undefined) {
        append(PROMPT_LOG, {
          event: "prompt",
          session: sessionId,
          prompt: blocks.map((block) =>
            typeof block?.data === "string"
              ? { ...block, data: `<${block.data.length} chars>` }
              : block,
          ),
        });
      }
      await probe("session/prompt", sessionId);
      if (!text.includes("HOLD")) {
        update(sessionId, {
          sessionUpdate: "agent_message_chunk",
          content: { type: "text", text: `Done (${ordinal}).` },
        });
        return { stopReason: "end_turn" };
      }
      // A held turn sends nothing, so what Stop finds does not depend on when it lands.
      await new Promise((resolve) => (session.cancel = resolve));
      session.cancel = undefined;
      return { stopReason: "cancelled" };
    }
    case "session/close": {
      const sessionId = String(params.sessionId);
      sessions.get(sessionId)?.cancel?.();
      sessions.delete(sessionId);
      return {};
    }
    default:
      return {};
  }
}

const input = Readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
input.on("line", (line) => {
  if (line.trim().length === 0) return;
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method === undefined) return;
  if (message.id === undefined || message.id === null) {
    if (message.method === "session/cancel") sessions.get(String(message.params?.sessionId))?.cancel?.();
    return;
  }
  handle(message).then(
    (result) => send({ id: message.id, result }),
    (error) => send({ id: message.id, error: { code: -32603, message: error.message } }),
  );
});

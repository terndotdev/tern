// A stand-in for an ACP agent (on ACP v2) for the own_mcp_sessions harness: it records the MCP
// servers each session opens or loads with and, as an agent's client would, asks the thread's
// tool server for its tools with the credential it was handed, as a session opens and on each
// prompt. Every record is a line of JSON in the file `MCP_PROBE_LOG` names.
import * as Readline from "node:readline";
import * as Fs from "node:fs";

const PROBE_LOG = process.env.MCP_PROBE_LOG;
const record = (entry) => Fs.appendFileSync(PROBE_LOG, `${JSON.stringify(entry)}\n`);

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
        clientInfo: { name: "fake-mcp-agent", version: "1.0.0" },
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
  const server = sessions.get(sessionId)?.server;
  record({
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
  });
  await probe(event, sessionId);
};

async function handle(message) {
  const params = message.params ?? {};
  switch (message.method) {
    case "initialize":
      return {
        protocolVersion: 2,
        info: { name: "fake-mcp-agent", version: "1.0.0" },
        capabilities: { session: {} },
        authMethods: [],
      };
    case "session/new": {
      created += 1;
      const sessionId = `session-${process.pid}-${created}`;
      await open("session/new", sessionId, params);
      return { sessionId };
    }
    case "session/resume":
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
      update(sessionId, {
        sessionUpdate: "user_message",
        messageId: `user-${ordinal}`,
        content: [{ type: "text", text }],
      });
      await probe("session/prompt", sessionId);
      setTimeout(() => {
        update(sessionId, { sessionUpdate: "state_update", state: "running" });
        update(sessionId, {
          sessionUpdate: "agent_message_chunk",
          messageId: `reply-${ordinal}`,
          content: { type: "text", text: "Done." },
        });
        update(sessionId, { sessionUpdate: "state_update", state: "idle", stopReason: "end_turn" });
      }, 15);
      return { messageId: `user-${ordinal}` };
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
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method === undefined || message.id === undefined || message.id === null) return;
  handle(message).then(
    (result) => send({ id: message.id, result }),
    (error) => send({ id: message.id, error: { code: -32603, message: error.message } }),
  );
});

// The Claude adapter's pipe (`src/claude/main.ts`) driven as tern-server drives it, with a fake
// Claude Code (`fixtures/fake-claude.mjs`) in place of the real one.
import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodePath from "node:path";
import { after, describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { CLAUDE_PROTOCOL_VERSION } from "../src/claude/protocol.ts";
import { Peer } from "../src/protocol.ts";

const here = NodePath.dirname(fileURLToPath(import.meta.url));
const fakeClaude = NodePath.join(here, "fixtures/fake-claude.mjs");

interface Pipe {
  readonly peer: Peer;
  readonly notifications: Array<{ readonly method: string; readonly params: any }>;
  readonly asks: Array<{ readonly method: string; readonly params: any }>;
  readonly next: (method: string, test?: (params: any) => boolean) => Promise<any>;
  readonly stop: () => void;
}

function startPipe(answers: Record<string, (params: any) => unknown> = {}): Pipe {
  const child = NodeChildProcess.spawn(
    process.execPath,
    [NodePath.join(here, "../src/claude/main.ts")],
    { stdio: ["pipe", "pipe", "inherit"] },
  );
  const notifications: Pipe["notifications"] = [];
  const asks: Pipe["asks"] = [];
  const listeners = new Set<() => void>();
  const peer = new Peer({
    input: child.stdout,
    output: child.stdin,
    onNotification: (method, params) => {
      notifications.push({ method, params });
      for (const listener of listeners) listener();
    },
    onRequest: async (method, params) => {
      asks.push({ method, params });
      const answer = answers[method];
      return answer === undefined ? null : answer(params);
    },
  });
  const next = (method: string, test: (params: any) => boolean = () => true) =>
    new Promise<any>((resolve) => {
      const check = () => {
        const found = notifications.find((entry) => entry.method === method && test(entry.params));
        if (found === undefined) return false;
        listeners.delete(listen);
        resolve(found.params);
        return true;
      };
      const listen = () => void check();
      if (!check()) listeners.add(listen);
    });
  return { peer, notifications, asks, next, stop: () => child.kill("SIGKILL") };
}

const options = (env: Record<string, string> = {}) => ({
  pathToClaudeCodeExecutable: fakeClaude,
  executable: "node",
  cwd: here,
  permissionMode: "default",
  env: { PATH: NodePath.dirname(process.execPath), HOME: process.env.HOME ?? here, ...env },
});

describe("the Claude adapter's pipe", () => {
  const pipes: Pipe[] = [];
  after(() => pipes.forEach((pipe) => pipe.stop()));

  it("refuses another protocol version and names the SDK's", async () => {
    const pipe = startPipe();
    pipes.push(pipe);
    await assert.rejects(pipe.peer.request("initialize", { protocolVersion: 0 }), /protocol 0/);
    const info = (await pipe.peer.request("initialize", {
      protocolVersion: CLAUDE_PROTOCOL_VERSION,
    })) as { protocolVersion: number; sdkVersion: string | null };
    assert.equal(info.protocolVersion, CLAUDE_PROTOCOL_VERSION);
    assert.match(info.sdkVersion ?? "", /^\d+\.\d+\.\d+/);
  });

  it("runs a query, forwards its messages and asks tern-server what canUseTool returns", async () => {
    const pipe = startPipe({
      "query.canUseTool": (params) => ({ behavior: "allow", updatedInput: params.input }),
    });
    pipes.push(pipe);
    await pipe.peer.request("initialize", { protocolVersion: CLAUDE_PROTOCOL_VERSION });
    await pipe.peer.request("query.start", {
      queryId: "q1",
      options: options(),
      callbacks: { canUseTool: true },
    });
    const init = (await pipe.peer.request("query.control", {
      queryId: "q1",
      operation: "initializationResult",
      input: {},
    })) as { account?: { email?: string } };
    assert.equal(init.account?.email, "fake@example.invalid");
    await pipe.peer.request("query.input", {
      queryId: "q1",
      message: { type: "user", message: { role: "user", content: "please ask" }, parent_tool_use_id: null },
    });
    const result = await pipe.next("query.message", (params) => params.message.type === "result");
    assert.equal(result.message.result, "decision: allow");
    const spawned = pipe.asks.find((entry) => entry.method === "query.spawned");
    assert.equal(spawned?.params.queryId, "q1");
    assert.equal(typeof spawned?.params.pid, "number");
    const canUseTool = pipe.asks.find((entry) => entry.method === "query.canUseTool");
    assert.deepEqual(canUseTool?.params.input, { command: "ls" });
    assert.equal(canUseTool?.params.toolName, "Bash");

    const renamed = await pipe.peer.request("query.control", {
      queryId: "q1",
      operation: "request",
      input: { subtype: "rename_session", title: "A title", source: "host" },
    });
    assert.deepEqual(renamed, { renamed: "A title" });

    await pipe.peer.request("query.close", { queryId: "q1" });
    const ended = await pipe.next("query.ended", (params) => params.queryId === "q1");
    assert.equal(ended.error, undefined);
    await assert.rejects(
      pipe.peer.request("query.input", {
        queryId: "q1",
        message: { type: "user", message: { role: "user", content: "late" }, parent_tool_use_id: null },
      }),
      /not running/,
    );
  });

  it("reports a CLI that exits before it answers, with what it wrote to stderr", async () => {
    const pipe = startPipe();
    pipes.push(pipe);
    await pipe.peer.request("initialize", { protocolVersion: CLAUDE_PROTOCOL_VERSION });
    await pipe.peer.request("query.start", {
      queryId: "q2",
      options: options({ FAKE_CLAUDE_EXIT: "3" }),
    });
    await pipe.peer.request("query.input", {
      queryId: "q2",
      message: { type: "user", message: { role: "user", content: "hello" }, parent_tool_use_id: null },
    });
    const ended = await pipe.next("query.ended", (params) => params.queryId === "q2");
    assert.equal(typeof ended.error?.message, "string");
    assert.match(ended.stderr, /refusing to start/);
  });
});

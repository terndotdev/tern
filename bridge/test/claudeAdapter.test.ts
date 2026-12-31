// The Claude adapter's pipe (`src/claude/main.ts`) driven as tern-server drives it, with a fake
// Claude Code (`fixtures/fake-claude.mjs`) in place of the real one.
import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFs from "node:fs";
import * as NodeOs from "node:os";
import * as NodePath from "node:path";
import { after, describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { CLAUDE_PROTOCOL_VERSION } from "../src/claude/protocol.ts";
import { ErrorCode, Peer } from "../src/protocol.ts";

const here = NodePath.dirname(fileURLToPath(import.meta.url));
const fakeClaude = NodePath.join(here, "fixtures/fake-claude.mjs");
/** How long a test waits for what must come. It only stops a test that hangs, so it is far more
 * than a slow computer needs. */
const PATIENCE_MS = 60_000;

interface Pipe {
  readonly peer: Peer;
  readonly notifications: Array<{ readonly method: string; readonly params: any }>;
  readonly asks: Array<{ readonly method: string; readonly params: any }>;
  readonly next: (method: string, test?: (params: any) => boolean) => Promise<any>;
  readonly stop: () => void;
  /** Closes the adapter's input, as tern-server going does. */
  readonly hangUp: () => void;
}

interface Launch {
  /** The adapter's entry, `src/claude/main.ts` unless a copy elsewhere is run. */
  readonly entry?: string;
  readonly env?: Record<string, string>;
}

function startPipe(answers: Record<string, (params: any) => unknown> = {}, launch: Launch = {}): Pipe {
  const child = NodeChildProcess.spawn(
    process.execPath,
    [launch.entry ?? NodePath.join(here, "../src/claude/main.ts")],
    { stdio: ["pipe", "pipe", "inherit"], env: { ...process.env, ...launch.env } },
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
  return { peer, notifications, asks, next, stop: () => child.kill("SIGKILL"), hangUp: () => child.stdin.end() };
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
  const scratch = NodeFs.mkdtempSync(NodePath.join(NodeOs.tmpdir(), "tern-claude-adapter-"));
  after(() => {
    pipes.forEach((pipe) => pipe.stop());
    NodeFs.rmSync(scratch, { recursive: true, force: true });
  });

  it("starts without the SDK and says so to every call that needs it", async () => {
    // A copy of the sources with no node_modules above it, as tern ships the adapter.
    const copy = NodePath.join(scratch, "without-sdk");
    NodeFs.cpSync(NodePath.join(here, "../src"), NodePath.join(copy, "src"), { recursive: true });
    const pipe = startPipe({}, {
      entry: NodePath.join(copy, "src/claude/main.ts"),
      env: { TERN_CLAUDE_SDK: NodePath.join(scratch, "not-installed") },
    });
    pipes.push(pipe);
    const info = (await pipe.peer.request("initialize", {
      protocolVersion: CLAUDE_PROTOCOL_VERSION,
    })) as { sdkVersion: string | null; sdkSource: string | null };
    assert.equal(info.sdkVersion, null);
    assert.equal(info.sdkSource, null);
    const missing = { code: ErrorCode.sdkMissing, message: /not installed/ };
    await assert.rejects(pipe.peer.request("claude.probe", { options: options() }), missing);
    await assert.rejects(
      pipe.peer.request("query.start", { queryId: "q0", options: options() }),
      missing,
    );
    await assert.rejects(
      pipe.peer.request("sessions.messages", { sessionId: "s", configDir: scratch }),
      missing,
    );
  });

  it("loads the SDK tern-server installed before the one in node_modules", async () => {
    const installed = NodePath.join(scratch, "installed");
    NodeFs.mkdirSync(installed, { recursive: true });
    NodeFs.writeFileSync(
      NodePath.join(installed, "package.json"),
      JSON.stringify({ version: "9.9.9", type: "module", main: "sdk.mjs" }),
    );
    NodeFs.writeFileSync(
      NodePath.join(installed, "sdk.mjs"),
      'export function query() { throw new Error("the installed SDK ran"); }\n',
    );
    const pipe = startPipe({}, { env: { TERN_CLAUDE_SDK: installed } });
    pipes.push(pipe);
    const info = (await pipe.peer.request("initialize", {
      protocolVersion: CLAUDE_PROTOCOL_VERSION,
    })) as { sdkVersion: string | null; sdkSource: string | null };
    assert.equal(info.sdkVersion, "9.9.9");
    assert.equal(info.sdkSource, "installed");
    await assert.rejects(
      pipe.peer.request("claude.probe", { options: options() }),
      /the installed SDK ran/,
    );
  });

  it("refuses another protocol version and names the SDK's", async () => {
    const pipe = startPipe();
    pipes.push(pipe);
    await assert.rejects(pipe.peer.request("initialize", { protocolVersion: 0 }), /protocol 0/);
    const info = (await pipe.peer.request("initialize", {
      protocolVersion: CLAUDE_PROTOCOL_VERSION,
    })) as { protocolVersion: number; sdkVersion: string | null; sdkSource: string | null };
    assert.equal(info.protocolVersion, CLAUDE_PROTOCOL_VERSION);
    assert.match(info.sdkVersion ?? "", /^\d+\.\d+\.\d+/);
    assert.equal(info.sdkSource, "local");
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

  describe("a probe that must finish", () => {
    const params = (home: string, finish: boolean) => ({
      options: options({ CLAUDE_CONFIG_DIR: home }),
      usage: true,
      settings: false,
      finish,
    });
    const accountHome = (name: string, usage: Record<string, unknown>) => {
      const home = NodePath.join(scratch, name);
      NodeFs.mkdirSync(home, { recursive: true });
      NodeFs.writeFileSync(
        NodePath.join(home, "fake-usage.json"),
        JSON.stringify({ email: `${name}@example.invalid`, ...usage }),
      );
      return home;
    };
    const log = (home: string) => {
      const file = NodePath.join(home, "fake-log");
      return NodeFs.existsSync(file) ? NodeFs.readFileSync(file, "utf8").trim().split("\n") : [];
    };
    const release = (home: string) => NodeFs.writeFileSync(NodePath.join(home, "release"), "");
    const running = (home: string) => {
      try {
        return process.kill(Number(NodeFs.readFileSync(NodePath.join(home, "fake-pid"), "utf8")), 0);
      } catch {
        return false;
      }
    };
    const until = async (test: () => boolean) => {
      const giveUp = performance.now() + PATIENCE_MS;
      while (!test()) {
        assert.ok(performance.now() < giveUp, "waited too long");
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
    };
    const connected = async () => {
      const pipe = startPipe();
      pipes.push(pipe);
      await pipe.peer.request("initialize", { protocolVersion: CLAUDE_PROTOCOL_VERSION });
      return pipe;
    };

    it("answers with the folder's account and limits once Claude Code exited on its own", async () => {
      const pipe = await connected();
      const home = accountHome("other", { rateLimits: { five_hour: { utilization: 12 } } });
      const answer = (await pipe.peer.request("claude.probe", params(home, true))) as any;
      assert.equal(answer.init.account.email, "other@example.invalid");
      assert.equal(answer.usage.ok.rate_limits.five_hour.utilization, 12);
      assert.deepEqual(log(home), ["start", "answered", "end"]);
    });

    it("goes on when its request is cancelled or the pipe closes, where a check stops", async () => {
      const held = { hold: true, rateLimits: {} };
      const pipe = await connected();
      const kept = accountHome("kept", held);
      const stopped = accountHome("stopped", held);
      const controller = new AbortController();
      const answers = [
        pipe.peer.request("claude.probe", params(kept, true), controller.signal),
        pipe.peer.request("claude.probe", params(stopped, false), controller.signal),
      ];
      await until(() => log(kept).length > 0 && log(stopped).length > 0);
      controller.abort();
      for (const answer of answers) await assert.rejects(answer, /cancelled/);
      await until(() => !running(stopped));
      assert.ok(running(kept));
      release(kept);
      await until(() => log(kept).includes("end"));
      assert.deepEqual(log(kept), ["start", "answered", "end"]);
      assert.ok(!log(stopped).includes("answered"));

      const closing = accountHome("closing", held);
      const last = pipe.peer.request("claude.probe", params(closing, true));
      last.catch(() => {});
      await until(() => log(closing).length > 0);
      pipe.hangUp();
      // Time for the adapter to stop it, were it to.
      await new Promise((resolve) => setTimeout(resolve, 500));
      assert.ok(running(closing));
      release(closing);
      await until(() => log(closing).includes("end"));
      assert.deepEqual(log(closing), ["start", "answered", "end"]);
    });

    it("fails when Claude Code exits before it answers", async () => {
      const pipe = await connected();
      const home = accountHome("exits", { exit: true });
      await assert.rejects(async () => {
        const answer = (await pipe.peer.request("claude.probe", params(home, true))) as any;
        // The SDK may tell the usage read itself first.
        throw new Error(answer.usage.error);
      }, /exited|closed|terminated/i);
    });
  });
});

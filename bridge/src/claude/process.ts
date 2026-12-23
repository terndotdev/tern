// Starts Claude Code in a process group of its own, as upstream's `spawnClaudeProcessGroup`
// (`ClaudeAdapterV2.ts`) does, so stopping it also stops the MCP servers and jobs it started.
// Windows has no process groups: there tern-server puts the process it records in a Job Object,
// which ends what Claude Code leaves running once it exits (`crates/server-process`).
import * as NodeChildProcess from "node:child_process";
import type { SpawnedProcess, SpawnOptions } from "@anthropic-ai/claude-agent-sdk";

// fd 4 holds the launch until tern-server has recorded the process it is about to become, so a
// restarted server can stop it. The shell enters the folder itself: a mount that hangs on chdir
// then hangs the shell, not this program. A watcher stops the group when fd 3, a pipe only this
// program holds, closes, which includes this program crashing.
const GROUP_WATCH_SCRIPT = [
  "read -r _ <&4 || exit 1",
  "exec 4<&-",
  "{ trap '' TERM; read -r _ <&3; kill -TERM 0; sleep 5; kill -KILL 0; } </dev/null >/dev/null 2>&1 &",
  'cd -P -- "$1" || exit 125',
  "shift",
  'exec "$@" 3<&-',
].join("\n");

export const WINDOWS = process.platform === "win32";

export interface GroupHooks {
  /** Asks tern-server to record `pid`; the launch waits for its answer, and a refusal stops it.
   * On Windows it starts at once. */
  readonly record: (pid: number) => Promise<void>;
  readonly onStderr: (text: string) => void;
  readonly onStderrClose: () => void;
  readonly onExit: () => void;
}

/** `kill(0)` would signal this program's own group and `kill(-1)` every process of the user. */
export function signalProcessGroup(pid: number | undefined, signal: NodeJS.Signals): void {
  if (pid === undefined || !Number.isSafeInteger(pid) || pid <= 1) return;
  try {
    process.kill(WINDOWS ? pid : -pid, signal);
  } catch {
    // It is gone already.
  }
}

function start(options: SpawnOptions): NodeChildProcess.ChildProcess {
  if (WINDOWS) {
    return NodeChildProcess.spawn(options.command, options.args, {
      cwd: options.cwd,
      env: options.env,
      signal: options.signal,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
  }
  // Relative to this program's folder, as a native cwd is; the `./` keeps CDPATH out of it.
  const cwd = options.cwd ?? ".";
  return NodeChildProcess.spawn(
    "/bin/sh",
    [
      "-c",
      GROUP_WATCH_SCRIPT,
      "tern-claude",
      cwd.startsWith("/") ? cwd : `./${cwd}`,
      options.command,
      ...options.args,
    ],
    {
      env: options.env,
      signal: options.signal,
      stdio: ["pipe", "pipe", "pipe", "pipe", "pipe"],
      detached: true,
    },
  );
}

export function spawnClaudeProcessGroup(
  options: SpawnOptions,
  hooks: GroupHooks,
): SpawnedProcess & { readonly pid: number | undefined } {
  const child = start(options);
  // Always drained, so a chatty CLI never blocks on a full stderr pipe.
  child.stderr?.setEncoding("utf8").on("data", hooks.onStderr).once("close", hooks.onStderrClose);
  child.once("exit", () => {
    // On Windows the id may name another process by now, and tern-server ends the rest.
    if (!WINDOWS) signalProcessGroup(child.pid, "SIGKILL");
    hooks.onExit();
  });
  if (WINDOWS && child.pid !== undefined) {
    hooks.record(child.pid).catch(() => child.kill("SIGKILL"));
  }
  const gate = child.stdio[4];
  if (child.pid !== undefined && gate !== null && gate !== undefined && "end" in gate) {
    gate.on("error", () => child.kill("SIGKILL"));
    hooks.record(child.pid).then(
      () => gate.end("ready\n"),
      () => {
        child.kill("SIGKILL");
        gate.destroy();
      },
    );
  }
  // Node's typings make stdin and stdout nullable once stdio has a fourth entry; both are pipes.
  return child as unknown as SpawnedProcess & { readonly pid: number | undefined };
}

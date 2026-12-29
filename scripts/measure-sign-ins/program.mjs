// Starting and stopping the programs the measurement works, and what they may see.
import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { setTimeout as pause } from "node:timers/promises";

/// The environment of a program that finds nothing of the person's: its home and its folders are in
/// `scratch`. WebKit on macOS keeps what pages store in the real Library all the same, which is why
/// nothing is stored there unless the computer is one to throw away.
export function strangerTo(scratch, more = {}) {
  const folder = (name) => {
    const made = path.join(scratch, name);
    fs.mkdirSync(made, { recursive: true, mode: 0o700 });
    return made;
  };
  const env = {
    ...process.env,
    HOME: folder("home"), USERPROFILE: folder("home"),
    APPDATA: folder("roaming"), LOCALAPPDATA: folder("local"),
    XDG_CONFIG_HOME: folder("config"), XDG_DATA_HOME: folder("data"), XDG_CACHE_HOME: folder("cache"),
    XDG_STATE_HOME: folder("state"), XDG_RUNTIME_DIR: folder("runtime"),
    TERN_KEYCHAIN: "off",
    ...more,
  };
  delete env.CLAUDE_CONFIG_DIR;
  delete env.CODEX_HOME;
  return env;
}

const running = new Set();
process.on("exit", () => {
  for (const child of running) child.kill("SIGKILL");
});

/// Starts `program`. What it says of its errors goes to the log, which is this one's own.
export function start(program, args, options = {}) {
  const child = spawn(program, args, { stdio: ["pipe", "pipe", "inherit"], ...options });
  running.add(child);
  child.ended = new Promise((resolve) => {
    child.once("error", (error) => resolve(`it did not start: ${error.message}`));
    child.once("exit", (code, signal) => resolve(`it ended with ${code ?? signal}`));
  }).finally(() => running.delete(child));
  return child;
}

/// Runs `program` to its end and answers how that went. This program does nothing else meanwhile, so no
/// timer of its own could end one that hangs: it is ended here after `limit` milliseconds. By SIGKILL,
/// since it may ignore another signal and would be waited for all the same.
export const tried = (program, args, limit = 60_000) =>
  spawnSync(program, args, { encoding: "utf8", timeout: limit, killSignal: "SIGKILL" });

/// The same for one that has to succeed. Answers what it printed.
export function run(program, ...args) {
  const { error, status, stderr, stdout } = tried(program, args);
  if (error?.code === "ETIMEDOUT") throw new Error(`${program} did not end in a minute.`);
  if (status !== 0) throw new Error(`${program} failed: ${error?.message ?? (stderr.trim() || "it does not say why")}`);
  return stdout.trim();
}

/// Waits for `child` to end by itself, and ends it after `limit` milliseconds. One that never came to
/// be has ended.
export async function finish(child, limit = 20_000) {
  if (!child) return;
  const late = new AbortController();
  const ended = await Promise.race([child.ended, pause(limit, undefined, { signal: late.signal }).catch(() => {})]);
  late.abort();
  if (ended === undefined) {
    child.kill("SIGKILL");
    await child.ended;
  }
}

/// A port of loopback that nothing listens on now.
export async function freePort() {
  const server = net.createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}

/// Tries `what` until it gives something, for `limit` milliseconds.
export async function until(what, limit, why) {
  const end = Date.now() + limit;
  for (;;) {
    const found = await what();
    if (found) return found;
    if (Date.now() > end) throw new Error(why);
    await pause(100);
  }
}

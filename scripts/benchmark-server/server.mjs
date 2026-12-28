// Starts tern-server as tern's app starts it, in a scratch folder, and asks it what the app
// asks: over a WebSocket that sends the app's session, and over HTTP for a page of history.
//
// The server gets an environment made here alone, as in scripts/smoke-server.mjs: every folder
// it keeps files in is in the scratch folder, and its PATH starts with stand-ins that do nothing,
// before the system's own programs. Every wait has a deadline, and no server outlives this
// process.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";

const WINDOWS = process.platform === "win32";
const SESSION = "tern-server session ";
const LISTENING = "tern-server listening on http://";
/** The programs a person may have set up that the server would run: the agents, Git and GitHub's
 * CLI. With every provider off it still asks the first `codex` on its PATH for its version.
 *
 * On Windows the server looks for the agents in the folders the registry keeps for the machine
 * and the person too. No variable stops that, but it looks there after its own PATH, so it finds
 * these first. */
const STAND_INS = ["claude", "codex", "agy", "git", "gh"];
/** The files a login shell reads, from which the server takes its PATH outside Windows. */
const PROFILES = [".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc"];
/** What no string in a frame can hold as it is, since JSON escapes its quotes. */
const SYNCHRONIZED = '"kind":"synchronized"';
const EXIT = '"_tag":"Exit"';
/** How far from either end of a frame they can be: both are short, and nothing long is before
 * the first of a chunk's values or after the last. */
const FRAME_END = 200;
/** How much of an error and of the server's log is shown. scripts/benchmark.py keeps 2,000
 * characters of both together (`ERROR_CHARACTERS`). */
const REASON = 900;
const LOG_TAIL = 1_000;
const EXIT_AFTER_SOCKET = 1_000;

const running = new Set();
process.on("exit", () => {
  for (const child of running) child.kill("SIGKILL");
});

/** Makes the folders and stand-ins the servers in `scratch` use, and the variables that name
 * them. */
export function isolate(scratch) {
  const folder = (...parts) => {
    const made = path.join(scratch, ...parts);
    fs.mkdirSync(made, { recursive: true, mode: 0o700 });
    return made;
  };
  const bin = folder("bin");
  for (const program of STAND_INS) {
    const file = path.join(bin, WINDOWS ? `${program}.cmd` : program);
    fs.writeFileSync(file, WINDOWS ? "@exit /b 1\r\n" : "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  }
  const system = process.env.SystemRoot ?? "C:\\Windows";
  const programs = WINDOWS ? [path.join(system, "System32"), system] : ["/usr/bin", "/bin"];
  const PATH = [bin, ...programs].join(path.delimiter);
  const [home, temporary] = [folder("home"), folder("tmp")];
  if (!WINDOWS) {
    for (const profile of PROFILES) {
      fs.writeFileSync(path.join(home, profile), `export PATH="${PATH}"\n`);
    }
  }
  return {
    PATH,
    HOME: home,
    TMPDIR: temporary,
    TERN_KEYCHAIN: "off",
    XDG_CACHE_HOME: folder("cache"),
    XDG_CONFIG_HOME: folder("config"),
    XDG_DATA_HOME: folder("data"),
    XDG_RUNTIME_DIR: folder("runtime"),
    XDG_STATE_HOME: folder("state"),
    ...(WINDOWS
      ? {
          // Programs do not start on Windows without the first.
          SystemRoot: system,
          USERPROFILE: home,
          APPDATA: folder("home", "AppData", "Roaming"),
          LOCALAPPDATA: folder("home", "AppData", "Local"),
          TEMP: temporary,
          TMP: temporary,
        }
      : { SHELL: fs.existsSync("/bin/zsh") ? "/bin/zsh" : "/bin/bash" }),
  };
}

/** Whether the frame starts or ends with `what`. A long one is not looked through, which would
 * take milliseconds while the clock runs. */
function says(frame, what) {
  return frame.slice(0, FRAME_END).includes(what) || frame.slice(-FRAME_END).includes(what);
}

/** A running tern-server and the socket to it. It answers one request at a time. */
export class Server {
  #child;
  #socket;
  #address;
  #token;
  #deadline;
  #log = "";
  #requests = 0;
  #receive = () => {};
  /** Rejects once the server or its socket is gone before `stop`. */
  #broken = Promise.withResolvers();
  #exited = Promise.withResolvers();
  #stopping = false;

  /** Starts `program` on the base folder `base`, gives the server to `use` once it is ready,
   * stops it as the app's exit does and returns what `use` did.
   *
   * No server is left however that goes, and an error comes with the end of the server's log. */
  static async run({ program, env, deadline }, base, use = () => {}) {
    const server = new Server(deadline);
    try {
      await server.#start(program, base, env);
      const result = await use(server);
      await server.#stop();
      return result;
    } catch (error) {
      await server.#kill();
      throw server.#explained(error);
    }
  }

  constructor(deadline) {
    this.#deadline = deadline;
    // Whoever waits next learns of it.
    this.#broken.promise.catch(() => {});
  }

  /** `ready` is how long it took from the start of the process until it answered an
   * authenticated call, in nanoseconds. */
  async #start(program, base, env) {
    const started = process.hrtime.bigint();
    this.#spawn(program, base, env);
    await this.#within(this.#connect(), "tern-server's start");
    await this.#call("server.probe", {});
    this.ready = Number(process.hrtime.bigint() - started);
  }

  #explained(error) {
    const reason = error.message.slice(0, REASON);
    const log = this.#log.trim();
    return new Error(log ? `${reason}\nThe end of tern-server's log:\n${log}` : reason);
  }

  #spawn(program, base, env) {
    const child = spawn(
      program,
      [
        ...["--listen", "127.0.0.1:0", "--own", base],
        ...["--app-session", "--no-dev-session", "--exit-with-stdin"],
      ],
      { cwd: env.HOME, env, stdio: ["pipe", "pipe", "pipe"], windowsHide: true },
    );
    this.#child = child;
    running.add(child);
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (text) => {
      this.#log = (this.#log + text).slice(-LOG_TAIL);
    });
    // A write to a server that is gone. Its exit says why.
    child.stdin.on("error", () => {});
    const ended = (why) => {
      running.delete(child);
      this.#exited.resolve(why);
      this.#fail(`tern-server ${why}`);
    };
    child.on("error", (error) => ended(`did not start: ${error.message}`));
    child.on("close", (code, signal) => ended(`exited with ${code ?? signal}`));
  }

  #fail(why) {
    this.#broken.reject(new Error(why));
  }

  async #connect() {
    for await (const line of readline.createInterface({ input: this.#child.stdout })) {
      if (line.startsWith(SESSION)) this.#token = line.slice(SESSION.length);
      if (!line.startsWith(LISTENING)) continue;
      this.#address = line.slice(LISTENING.length);
      break;
    }
    this.#child.stdout.resume();
    if (this.#address === undefined) return this.#broken.promise;
    const socket = new WebSocket(`ws://${this.#address}/ws`, {
      headers: { authorization: `Bearer ${this.#token}` },
    });
    this.#socket = socket;
    socket.addEventListener("message", ({ data }) => {
      if (data === '{"_tag":"Ping"}') socket.send('{"_tag":"Pong"}');
      else this.#receive(data);
    });
    // A server that is gone says why once its exit is known, which comes after its socket's.
    const closed = () => this.#stopping || this.#fail("tern-server closed the socket");
    for (const event of ["error", "close"]) {
      socket.addEventListener(event, () => setTimeout(closed, EXIT_AFTER_SOCKET).unref());
    }
    return new Promise((resolve) => socket.addEventListener("open", resolve, { once: true }));
  }

  /** What `promise` gives, unless the server is gone or the deadline passes first. */
  async #within(promise, what) {
    let timer;
    const late = new Promise((_, reject) => {
      const seconds = this.#deadline / 1_000;
      timer = setTimeout(() => reject(new Error(`${what} took over ${seconds} s`)), this.#deadline);
    });
    try {
      return await Promise.race([promise, this.#broken.promise, late]);
    } finally {
      clearTimeout(timer);
    }
  }

  /** Sends a request and hands `receive` each frame that comes, until it returns something. */
  #request(tag, payload, receive) {
    const id = String((this.#requests += 1));
    const answered = new Promise((resolve) => {
      this.#receive = (frame) => {
        const answer = receive(frame, id);
        if (answer !== undefined) resolve(answer);
      };
    });
    this.#socket.send(JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] }));
    return this.#within(answered, tag);
  }

  async #call(tag, payload) {
    const exit = await this.#request(tag, payload, (frame) =>
      says(frame, EXIT) ? JSON.parse(frame).exit : undefined,
    );
    if (exit._tag !== "Success") throw new Error(`${tag} failed: ${JSON.stringify(exit)}`);
    return exit.value;
  }

  /** Subscribes and reads the stream until it says the client has caught up, then ends it.
   *
   * `time` runs from the request to that frame, in nanoseconds. The frames are only read once
   * the clock has stopped. */
  async synchronize(tag, payload) {
    const frames = [];
    const start = process.hrtime.bigint();
    const marked = { ...payload, requestCompletionMarker: true };
    const end = await this.#request(tag, marked, (frame, id) => {
      const now = process.hrtime.bigint();
      frames.push(frame);
      if (says(frame, SYNCHRONIZED) || says(frame, EXIT)) return now;
      // The next chunk comes only once this one is acknowledged.
      this.#socket.send(`{"_tag":"Ack","requestId":"${id}"}`);
      return undefined;
    });
    const last = frames.at(-1);
    if (!says(last, SYNCHRONIZED)) {
      throw new Error(`${tag} ended before it was synchronized: ${last}`);
    }
    await this.#interrupt(tag);
    return {
      time: Number(end - start),
      items: frames.flatMap((frame) => JSON.parse(frame).values),
    };
  }

  #interrupt(tag) {
    const ended = new Promise((resolve) => {
      this.#receive = (frame) => says(frame, EXIT) && resolve();
    });
    this.#socket.send(`{"_tag":"Interrupt","requestId":"${this.#requests}"}`);
    return this.#within(ended, `The end of ${tag}`);
  }

  /** The page of a thread's history before `cursor`, and the nanoseconds until all of it came. */
  async history(thread, cursor) {
    const url = new URL(
      `/api/orchestration/threads/${encodeURIComponent(thread)}/history`,
      `http://${this.#address}`,
    );
    url.searchParams.set("cursor", cursor);
    const headers = {
      authorization: `Bearer ${this.#token}`,
      "x-tern-orchestration-protocol": "2",
    };
    const start = process.hrtime.bigint();
    const read = fetch(url, { headers }).then(async (answer) => [answer, await answer.text()]);
    const [response, body] = await this.#within(read, "A page of history");
    const time = Number(process.hrtime.bigint() - start);
    if (!response.ok) throw new Error(`A page of history failed with ${response.status}: ${body}`);
    return { time, page: JSON.parse(body) };
  }

  /** Stops the server as the app's exit does, by closing its standard input. */
  async #stop() {
    this.#stopping = true;
    this.#child.stdin.end();
    let timer;
    const late = new Promise((resolve) => {
      timer = setTimeout(resolve, this.#deadline, `did not stop in ${this.#deadline / 1_000} s`);
    });
    const how = await Promise.race([this.#exited.promise, late]);
    clearTimeout(timer);
    if (how !== "exited with 0") {
      throw new Error(`tern-server ${how} once its standard input closed`);
    }
  }

  /** Ends the server at once, whatever it is doing. */
  async #kill() {
    this.#stopping = true;
    if (!running.has(this.#child)) return;
    this.#child.kill("SIGKILL");
    await this.#exited.promise;
  }
}

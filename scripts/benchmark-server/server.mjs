// Starts tern-server as tern's app starts it, in a scratch folder, and asks it what the app
// asks: over a WebSocket that sends the app's session, and over HTTP for a page of history.
//
// The server gets an environment made here alone, as in scripts/smoke-server.mjs: every folder
// it keeps files in is in the scratch folder, and its PATH holds the system's own programs after
// stand-ins for the agents', which do nothing. Every wait has a deadline, and no server outlives
// this process.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";

const WINDOWS = process.platform === "win32";
const SESSION = "tern-server session ";
const LISTENING = "tern-server listening on http://";
/** The agents' programs. Nothing asks for them, since the settings turn every provider off. */
const AGENTS = ["claude", "codex", "agy"];
/** The files a login shell reads, from which the server takes its PATH outside Windows. */
const PROFILES = [".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc"];
/** What no string in a frame can hold as it is, since JSON escapes its quotes. */
const SYNCHRONIZED = '"kind":"synchronized"';
const EXIT = '"_tag":"Exit"';
/** How much of a server's log an error shows. */
const LOG_TAIL = 4_000;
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
  for (const agent of AGENTS) {
    const file = path.join(bin, WINDOWS ? `${agent}.cmd` : agent);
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

  /** Starts `program` on the base folder `base` and waits until it answers an authenticated
   * call. `ready` is how long that took from the start of the process, in nanoseconds. */
  static async start(program, base, env, deadline) {
    const server = new Server(deadline);
    try {
      const started = process.hrtime.bigint();
      server.#spawn(program, base, env);
      await server.#within(server.#connect(), "tern-server's start");
      await server.#call("server.probe", {});
      server.ready = Number(process.hrtime.bigint() - started);
      return server;
    } catch (error) {
      await server.kill();
      throw error;
    }
  }

  constructor(deadline) {
    this.#deadline = deadline;
    // Whoever waits next learns of it.
    this.#broken.promise.catch(() => {});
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
    const log = this.#log.trim();
    this.#broken.reject(new Error(log ? `${why}. Its log ends with:\n${log}` : why));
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
      frame.includes(EXIT) ? JSON.parse(frame).exit : undefined,
    );
    if (exit._tag !== "Success") throw new Error(`${tag} failed: ${JSON.stringify(exit)}`);
    return exit.value;
  }

  /** Subscribes and reads the stream until it says the client has caught up, then ends it.
   *
   * `time` runs from the request to that frame, in nanoseconds. The frames are looked through
   * for it meanwhile, and only read once the clock has stopped. */
  async synchronize(tag, payload) {
    const frames = [];
    const start = process.hrtime.bigint();
    const marked = { ...payload, requestCompletionMarker: true };
    const end = await this.#request(tag, marked, (frame, id) => {
      const now = process.hrtime.bigint();
      frames.push(frame);
      if (frame.includes(SYNCHRONIZED) || frame.includes(EXIT)) return now;
      // The next chunk comes only once this one is acknowledged.
      this.#socket.send(`{"_tag":"Ack","requestId":"${id}"}`);
      return undefined;
    });
    const last = frames.at(-1);
    if (!last.includes(SYNCHRONIZED)) {
      throw new Error(`${tag} ended before it was synchronized: ${last.slice(0, LOG_TAIL)}`);
    }
    await this.#interrupt(tag);
    return {
      time: Number(end - start),
      items: frames.flatMap((frame) => JSON.parse(frame).values),
    };
  }

  #interrupt(tag) {
    const ended = new Promise((resolve) => {
      this.#receive = (frame) => frame.includes(EXIT) && resolve();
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
  async stop() {
    this.#stopping = true;
    this.#child.stdin.end();
    let timer;
    const late = new Promise((resolve) => {
      timer = setTimeout(resolve, this.#deadline, `did not stop in ${this.#deadline / 1_000} s`);
    });
    const how = await Promise.race([this.#exited.promise, late]);
    clearTimeout(timer);
    if (how !== "exited with 0") {
      await this.kill();
      throw new Error(`tern-server ${how} once its standard input closed`);
    }
  }

  /** Ends the server at once, whatever it is doing. */
  async kill() {
    this.#stopping = true;
    if (!running.has(this.#child)) return;
    this.#child.kill("SIGKILL");
    await this.#exited.promise;
  }
}

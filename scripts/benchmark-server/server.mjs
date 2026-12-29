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
import { setTimeout as sleep } from "node:timers/promises";

const WINDOWS = process.platform === "win32";
const SESSION = "tern-server session ";
const LISTENING = "tern-server listening on http://";
/** What comes before what the database has done: the statements a client waited for, the steps
 * SQLite took for them, and the statements of the server's own work (`tell` in
 * crates/server/src/main.rs). */
const WORK = "tern-server database work ";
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
/** How long a server has done nothing of its own before it counts as settled, and how often that
 * is waited for. */
const QUIET = 500;
const QUIET_TRIES = 20;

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

/** What a line about the server's database says, without its first words. */
function numbersIn(line) {
  const [statements, steps, own] = line.split(" ").map(Number);
  return { statements, steps, own };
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
  /** Whether it was asked to count what its database does. */
  #counting;
  /** Takes what the server says that is. */
  #tell;
  /** The first of it, from before it listened. A server that does not count says nothing. */
  begun;
  /** The bytes of its answers so far, only added up while it counts. */
  #answered = 0;
  /** The scratch folder as an answer spells it. */
  #folder;
  /** Rejects once the server or its socket is gone before `stop`. */
  #broken = Promise.withResolvers();
  #exited = Promise.withResolvers();
  #stopping = false;

  /** Starts `program` on the base folder `base`, gives the server to `use` once it is ready,
   * stops it as the app's exit does and returns what `use` did.
   *
   * With `counting`, the server counts what its database does (`done`). It then takes longer,
   * so nothing is timed on it. A build from before #1704 does not know how.
   *
   * No server is left however that goes, and an error comes with the end of the server's log. */
  static async run(setup, base, use = () => {}) {
    const { program, env, deadline, counting = false } = setup;
    const server = new Server(deadline, counting, path.dirname(env.HOME));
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

  constructor(deadline, counting, scratch) {
    this.#deadline = deadline;
    this.#counting = counting;
    this.#tell = (line) => {
      this.begun = numbersIn(line);
    };
    this.#folder = JSON.stringify(scratch).slice(1, -1);
    // Whoever waits next learns of it.
    this.#broken.promise.catch(() => {});
  }

  /** `ready` is how long it took from the start of the process until it answered an
   * authenticated call, in nanoseconds. */
  async #start(program, base, env) {
    const started = process.hrtime.bigint();
    this.#spawn(program, base, this.#counting ? { ...env, TERN_DATABASE_WORK: "1" } : env);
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
    // One that exits before it listens never gets here, and its exit says why.
    await new Promise((listening) => {
      readline.createInterface({ input: this.#child.stdout }).on("line", (line) => {
        if (line.startsWith(SESSION)) this.#token = line.slice(SESSION.length);
        if (line.startsWith(WORK)) this.#tell(line.slice(WORK.length));
        if (!line.startsWith(LISTENING)) return;
        this.#address = line.slice(LISTENING.length);
        listening();
      });
    });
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
    const answer = await this.#request(tag, payload, (frame) =>
      says(frame, EXIT) ? frame : undefined,
    );
    this.#measure([answer]);
    const { exit } = JSON.parse(answer);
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
    this.#measure(frames);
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
    this.#measure([body]);
    return { time, page: JSON.parse(body) };
  }

  /** Adds up the bytes of an answer, but for the two things in it whose length is the run's and
   * not the answer's: the number of the request, and the scratch folder the projects are in.
   * The times and ids the server made anew are as long each time. */
  #measure(answer) {
    if (!this.#counting) return;
    const request = `"requestId":"${this.#requests}"`;
    for (const text of answer) {
      const same = text.replace(request, "").replaceAll(this.#folder, "");
      this.#answered += Buffer.byteLength(same);
    }
  }

  /** What the server and its database have done since it started: the `statements` its clients
   * waited for and the `steps` of those, the statements of its `own` work, and the bytes of its
   * `answers`. A server that does not count has the last one alone. */
  async done() {
    const answers = this.#answered;
    if (this.begun === undefined) return { answers };
    const told = new Promise((resolve) => {
      this.#tell = resolve;
    });
    this.#child.stdin.write("\n");
    const line = await this.#within(told, "Saying what its database did");
    return { ...numbersIn(line), answers };
  }

  /** Waits a moment, and until the server's database is done with what it began by itself. One
   * that never is goes on as it is, and what is counted then shows it. */
  async settle() {
    let { own } = await this.done();
    for (let tries = 0; tries < QUIET_TRIES; tries += 1) {
      await sleep(QUIET);
      const now = await this.done();
      if (now.own === own) return;
      own = now.own;
    }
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

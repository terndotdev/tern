// A client of the tern-server the app runs, paired with it the way another device is:
// `tern-server auth pairing create` mints a one-time code in the server's folder, and the server
// trades it for a session. The app keeps its own session to itself, so this is a second one.
//
// Every wait has a limit and says what it waited for (`until`).
import { spawnSync } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";

/** What the scenario does, as `tern-server auth pairing create --help` names it. */
const SCOPES = [
  ...["orchestration:read", "orchestration:operate", "providers:manage", "settings:write"],
  ...["terminal:read", "terminal:operate", "filesystem:read"],
];
const CALL_SECONDS = 60;
const POLL = 250;

/** What `probe` gives, once it gives something. It is asked again until then, for `seconds`. What
 * it passes to `saw` tells what there was instead. */
export async function until(what, seconds, probe) {
  const deadline = Date.now() + seconds * 1_000;
  let seen;
  const saw = (value) => {
    seen = typeof value === "string" ? value : JSON.stringify(value);
  };
  for (;;) {
    const found = await probe(saw);
    if (found !== undefined && found !== false) return found;
    if (Date.now() >= deadline) {
      const instead = seen === undefined ? "" : `, and saw ${seen.slice(0, 1_500)}`;
      throw new Error(`waited ${seconds} s for ${what}${instead}`);
    }
    await sleep(POLL);
  }
}

/** `promise`, unless it takes longer than `seconds`. */
export async function within(what, seconds, promise) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`waited ${seconds} s for ${what}`)), seconds * 1_000);
  });
  try {
    return await Promise.race([promise, late]);
  } finally {
    clearTimeout(timer);
  }
}

export class Client {
  #address;
  #token;
  #socket;
  /** Why nothing is answered any more, once the connection is closed. */
  #lost;
  #requests = 0;
  /** What takes the messages about each request that has not ended. */
  #waiting = new Map();

  /** Pairs with the server at `address`, whose program is `server` and folder is `base`. `secret`
   * is told each credential, so none ends up in a log. */
  static async pair({ address, server, base, env, secret }) {
    const mint = ["auth", "pairing", "create", "--base-dir", base, "--json", "--ttl", "5m"];
    const minted = spawnSync(server, [...mint, ...SCOPES.flatMap((scope) => ["--scope", scope])], {
      env,
      encoding: "utf8",
      timeout: CALL_SECONDS * 1_000,
      windowsHide: true,
    });
    if (minted.status !== 0) {
      const why = minted.error?.message ?? minted.stderr;
      throw new Error(`tern-server made no pairing code: ${why}`);
    }
    const code = JSON.parse(minted.stdout).credential;
    secret(code);
    const answer = await fetch(`http://${address}/oauth/token`, {
      method: "POST",
      signal: AbortSignal.timeout(CALL_SECONDS * 1_000),
      body: new URLSearchParams({
        grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
        subject_token: code,
        subject_token_type: "urn:tern:params:oauth:token-type:environment-bootstrap",
        requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
        client_label: "installed app check",
      }),
    });
    if (!answer.ok) throw new Error(`pairing was answered with HTTP ${answer.status}`);
    const token = (await answer.json()).access_token;
    secret(token);
    const client = new Client(address, token);
    await within("the server to take a connection", CALL_SECONDS, client.#connect());
    return client;
  }

  constructor(address, token) {
    this.#address = address;
    this.#token = token;
  }

  #connect() {
    const socket = new WebSocket(`ws://${this.#address}/ws`, {
      headers: { authorization: `Bearer ${this.#token}` },
    });
    this.#socket = socket;
    socket.addEventListener("message", ({ data }) => {
      for (const message of [JSON.parse(data)].flat()) this.#receive(message);
    });
    return new Promise((resolve, reject) => {
      const lost = () => {
        this.#lost = new Error("the server closed the connection");
        reject(this.#lost);
        for (const { fail } of this.#waiting.values()) fail(this.#lost);
        this.#waiting.clear();
      };
      socket.addEventListener("open", resolve, { once: true });
      socket.addEventListener("error", lost);
      socket.addEventListener("close", lost);
    });
  }

  #send(message) {
    this.#socket.send(JSON.stringify(message));
  }

  #receive(message) {
    if (message._tag === "Ping") return this.#send({ _tag: "Pong" });
    const { requestId } = message;
    const request = this.#waiting.get(requestId);
    if (request === undefined) return undefined;
    if (message._tag === "Chunk") {
      this.#send({ _tag: "Ack", requestId });
      for (const value of message.values) request.item(value);
    } else if (message._tag === "Exit") {
      this.#waiting.delete(requestId);
      request.end(message.exit);
    }
    return undefined;
  }

  #request(tag, payload, item = () => {}) {
    if (this.#lost !== undefined) throw this.#lost;
    const id = String((this.#requests += 1));
    const ended = new Promise((end, fail) => {
      this.#waiting.set(id, { item, end, fail });
    });
    // A stream may end when nobody waits for it any more.
    ended.catch(() => {});
    this.#send({ _tag: "Request", id, tag, payload, headers: [] });
    return { id, ended };
  }

  /** What the server answers. One that it refuses is an error. */
  async call(tag, payload, seconds = CALL_SECONDS) {
    const exit = await within(`an answer to ${tag}`, seconds, this.#request(tag, payload).ended);
    if (exit._tag !== "Success") throw new Error(`${tag} was refused: ${JSON.stringify(exit)}`);
    return exit.value;
  }

  /** Follows a stream until the connection closes. `item` takes each of its values. */
  stream(tag, payload, item) {
    this.#request(tag, payload, item);
  }

  /** The thread as it is now, as the app gets it when it opens the thread. */
  async thread(threadId) {
    let taken;
    const first = new Promise((resolve) => {
      taken = resolve;
    });
    const { id, ended } = this.#request("orchestration.subscribeThread", { threadId }, taken);
    const refused = ended.then((exit) => {
      throw new Error(`the thread could not be read: ${JSON.stringify(exit)}`);
    });
    refused.catch(() => {});
    const what = "the thread's conversation";
    const { projection } = await within(what, CALL_SECONDS, Promise.race([first, refused]));
    this.#send({ _tag: "Interrupt", requestId: id });
    return projection;
  }

  /** Sends or gets the bytes at a URL the server gave. */
  async fetch(relativeUrl, options = {}) {
    const answer = await fetch(new URL(relativeUrl, `http://${this.#address}`), {
      signal: AbortSignal.timeout(CALL_SECONDS * 1_000),
      ...options,
    });
    if (!answer.ok) throw new Error(`the server answered an attachment with HTTP ${answer.status}`);
    return Buffer.from(await answer.arrayBuffer());
  }

  close() {
    this.#waiting.clear();
    this.#socket?.close();
  }
}

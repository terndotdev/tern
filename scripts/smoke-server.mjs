// Starts tern-server as tern.app starts it, on a scratch base folder with the packed provider
// bridge, and checks that it answers: the bridge starts and passes the handshake, a client with
// the app's session connects, and the provider registry answers `server.refreshProviders` with
// its providers. CI runs it on the bundle it built (docs/ci.md).
//
// The server runs with `HOME`, `TMPDIR` and the base folder inside the scratch folder and a
// `PATH` of only Node and the system tools, whose shell profiles set the same `PATH`, since the
// bridge puts its login shell's `PATH` first: it never reaches the developer's own CLIs or data.
//
// usage: node scripts/smoke-server.mjs <tern-server> <packed bridge> <empty scratch folder>
// with TERN_NODE naming the Node 26.13.1 that runs the bridge (default: this Node).
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";

const [server, bridge, scratchArg] = process.argv.slice(2);
if (!server || !bridge || !scratchArg) {
  console.error("usage: node scripts/smoke-server.mjs <tern-server> <packed bridge> <scratch>");
  process.exit(2);
}
const node = process.env.TERN_NODE ?? process.execPath;
fs.mkdirSync(scratchArg, { recursive: true });
const scratch = fs.realpathSync(scratchArg);
if (fs.readdirSync(scratch).length > 0) throw new Error(`${scratch} must be empty`);
const home = path.join(scratch, "home");
const tmp = path.join(scratch, "tmp");
const base = path.join(scratch, "base");
for (const dir of [home, tmp]) fs.mkdirSync(dir, { recursive: true });
const PATH = `${path.dirname(node)}:/usr/bin:/bin`;
for (const profile of [".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc"]) {
  fs.writeFileSync(path.join(home, profile), `export PATH="${PATH}"\n`);
}

const TIMEOUT_MS = 90_000;
const deadline = setTimeout(() => fail(`no answer in ${TIMEOUT_MS / 1000} s`), TIMEOUT_MS);
const log = fs.createWriteStream(path.join(scratch, "server.log"));
const child = spawn(
  server,
  ["--listen", "127.0.0.1:0", "--own", base, "--app-session", "--no-dev-session", "--exit-with-stdin"],
  {
    env: { HOME: home, TMPDIR: tmp, PATH, TERN_NODE: node, TERN_BRIDGE: bridge, TERN_KEYCHAIN: "off" },
    stdio: ["pipe", "pipe", "pipe"],
  },
);
child.stderr.pipe(log);
child.on("exit", (code, signal) => fail(`tern-server exited (${code ?? signal})`));
// tern-server starts the bridge as it starts, and logs whether the handshake held.
const bridgeStarted = new Promise((resolve) => {
  readline.createInterface({ input: child.stderr }).on("line", (line) => {
    if (line.includes("the bridge started")) resolve();
    if (line.includes("the provider bridge did not start")) fail("the bridge did not start");
  });
});

function fail(message) {
  console.error(`smoke: ${message}; the server's log:`);
  try {
    process.stderr.write(fs.readFileSync(path.join(scratch, "server.log"), "utf8").slice(-8_000));
  } catch {}
  child.kill("SIGKILL");
  process.exit(1);
}

let token;
const lines = readline.createInterface({ input: child.stdout });
for await (const line of lines) {
  if (line.startsWith("tern-server session ")) token = line.slice("tern-server session ".length);
  const listening = /^tern-server listening on http:\/\/(\S+)$/.exec(line);
  if (listening) {
    if (token === undefined) fail("no app session before the listening line");
    await check(listening[1]);
    break;
  }
}

async function check(address) {
  const started = Date.now();
  // Node's WebSocket takes headers, as tern's app sends its session.
  const socket = new WebSocket(`ws://${address}/ws`, { headers: { authorization: `Bearer ${token}` } });
  let answered = false;
  socket.addEventListener("error", () => answered || fail("the socket failed"));
  await new Promise((resolve) => socket.addEventListener("open", resolve, { once: true }));
  const exit = await new Promise((resolve) => {
    socket.addEventListener("message", (event) => {
      const messages = [JSON.parse(event.data)].flat();
      for (const message of messages) {
        if (message._tag === "Ping") socket.send(JSON.stringify({ _tag: "Pong" }));
        if (message._tag === "Exit" && message.requestId === "1") resolve(message.exit);
      }
    });
    socket.send(
      JSON.stringify({ _tag: "Request", id: "1", tag: "server.refreshProviders", payload: {}, headers: [] }),
    );
  });
  const providers = exit?._tag === "Success" ? exit.value?.providers : undefined;
  if (!Array.isArray(providers) || providers.length === 0) {
    fail(`server.refreshProviders answered no providers: ${JSON.stringify(exit).slice(0, 2_000)}`);
  }
  answered = true;
  const names = providers.map((provider) => provider.driver ?? provider.instanceId).join(", ");
  console.log(`smoke: the server answered in ${Date.now() - started} ms with ${providers.length} providers (${names})`);
  await bridgeStarted;
  console.log("smoke: the bridge started");
  socket.close();
  clearTimeout(deadline);
  child.removeAllListeners("exit");
  // Closing its standard input stops it, as the app's exit does.
  child.stdin.end();
  const code = await new Promise((resolve) => child.on("exit", resolve));
  if (code !== 0) fail(`tern-server stopped with ${code}`);
  console.log("smoke: tern-server stopped");
}

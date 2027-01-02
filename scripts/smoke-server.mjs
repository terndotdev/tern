// Starts tern-server as tern.app starts it, on a scratch base folder with the packed Claude
// adapter, and checks that it answers: a client with the app's session connects, and the provider
// registry answers `server.refreshProviders` with its providers, among them Claude checked
// through the adapter. CI runs it on the bundle it built (docs/ci.md).
//
// Claude's check runs `claude --version`, then a probe through the adapter's SDK, which starts
// Claude Code and reads what it reports at start. `claude` here is the fake Claude Code the
// adapter's tests use (`bridge/test/fixtures/fake-claude.mjs`), which never reaches a model, so the
// Claude row shows the fake's account and command only if the adapter answered `initialize` and
// ran the SDK.
//
// tern ships no Claude Agent SDK: tern-server installs it into `tools/claude-agent-sdk/<version>`
// in its base folder when the person asks. With TERN_SMOKE_CLAUDE_SDK naming the pinned SDK's
// package folder (as npm installs it in bridge/), the check puts it there first, as that install
// leaves it, and expects the probe. Without it, it expects Claude to say the SDK is not installed,
// which the adapter answers only once it started. A release build takes no other registry, so the
// install itself is tested by crates/server/tests/it/claude_pipe.rs, not here.
//
// The server runs with `HOME`, `TMPDIR` and the base folder inside the scratch folder and a
// `PATH` of only Node, the fake `claude` and the system tools, whose shell profiles set the same
// `PATH`, since the server puts its login shell's `PATH` first: it never reaches the developer's
// own CLIs or data.
//
// usage: node scripts/smoke-server.mjs <tern-server> <packed adapter> <empty scratch folder>
// Use "-" for the adapter path to test the server's installed lookup.
// TERN_NODE names the Node that runs the adapter (default: this Node).
// TERN_SMOKE_CLAUDE_SDK names the pinned Claude Agent SDK's package folder to install first.
// --check-web verifies the installed browser client and routing on the same listener. With
// TERN_WEB_STATE=1, as for scripts/bundle-web.sh, the client has to hold the desktop's rules too.
// --seed-linux-profile leaves a test profile for the native package upgrade check.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";
import { fileURLToPath } from "node:url";

const [server, bridge, scratchArg, mode] = process.argv.slice(2);
if (!server || !bridge || !scratchArg) {
  console.error("usage: node scripts/smoke-server.mjs <tern-server> <packed adapter> <scratch>");
  process.exit(2);
}
const node = process.env.TERN_NODE ?? process.execPath;
const fakeClaude = fileURLToPath(new URL("../bridge/test/fixtures/fake-claude.mjs", import.meta.url));
fs.mkdirSync(scratchArg, { recursive: true });
const scratch = fs.realpathSync(scratchArg);
if (fs.readdirSync(scratch).length > 0) throw new Error(`${scratch} must be empty`);
const home = path.join(scratch, "home");
const tmp = path.join(scratch, "tmp");
const bin = path.join(scratch, "bin");
const profile = mode === "--seed-linux-profile" ? path.join(home, "Library/Application Support/tern") : undefined;
const base = profile ? path.join(profile, "server") : path.join(scratch, "base");
for (const dir of [home, tmp, bin]) fs.mkdirSync(dir, { recursive: true });
fs.writeFileSync(path.join(bin, "claude"), `#!/bin/sh\nexec "${node}" "${fakeClaude}" "$@"\n`, { mode: 0o755 });
const PATH = `${bin}:${path.dirname(node)}:/usr/bin:/bin`;
const shellProfiles = [".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc"];
for (const name of shellProfiles) {
  fs.writeFileSync(path.join(home, name), `export PATH="${PATH}"\n`);
}

const TIMEOUT_MS = 90_000;
const deadline = setTimeout(() => fail(`no answer in ${TIMEOUT_MS / 1000} s`), TIMEOUT_MS);
const log = fs.createWriteStream(path.join(scratch, "server.log"));
const env = {
  HOME: home, TMPDIR: tmp, PATH, TERN_NODE: node, TERN_KEYCHAIN: "off",
  XDG_CONFIG_HOME: path.join(scratch, "config"), XDG_DATA_HOME: path.join(scratch, "data"),
  XDG_CACHE_HOME: path.join(scratch, "cache"), XDG_STATE_HOME: path.join(scratch, "state"),
  XDG_RUNTIME_DIR: path.join(scratch, "runtime"),
};
fs.mkdirSync(env.XDG_RUNTIME_DIR, { mode: 0o700 });
if (bridge !== "-") env.TERN_BRIDGE = bridge;
const sdk = installSdk(process.env.TERN_SMOKE_CLAUDE_SDK);
const child = spawn(
  server,
  ["--listen", "127.0.0.1:0", "--own", base, "--app-session", "--no-dev-session", "--exit-with-stdin"],
  {
    env,
    stdio: ["pipe", "pipe", "pipe"],
  },
);
child.stderr.pipe(log);
child.on("exit", (code, signal) => fail(`tern-server exited (${code ?? signal})`));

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
  if (mode === "--check-web") await checkWeb(address);
  const started = Date.now();
  // Node's WebSocket takes headers, as tern's app sends its session.
  const socket = new WebSocket(`ws://${address}/ws`, { headers: { authorization: `Bearer ${token}` } });
  let answered = false;
  socket.addEventListener("error", () => answered || fail("the socket failed"));
  await new Promise((resolve) => socket.addEventListener("open", resolve, { once: true }));
  const exit = await call(socket, "1", "server.refreshProviders", {});
  const providers = exit?._tag === "Success" ? exit.value?.providers : undefined;
  if (!Array.isArray(providers) || providers.length === 0) {
    fail(`server.refreshProviders answered no providers: ${JSON.stringify(exit).slice(0, 2_000)}`);
  }
  answered = true;
  const names = providers.map((provider) => provider.driver ?? provider.instanceId).join(", ");
  console.log(`smoke: the server answered in ${Date.now() - started} ms with ${providers.length} providers (${names})`);
  const claude = providers.find((provider) => provider.driver === "claudeAgent");
  if (sdk !== undefined) {
    // The fake Claude Code's command reaches the row only through the adapter's probe.
    const probed = claude?.slashCommands?.some((command) => command?.name === "fake");
    if (!probed) {
      fail(`Claude was not checked through the adapter: ${JSON.stringify(claude).slice(0, 2_000)}`);
    }
    console.log(`smoke: the Claude adapter answered and ran the installed SDK ${sdk}`);
  } else {
    if (!claude?.message?.startsWith("The Claude Agent SDK is not installed.")) {
      fail(`Claude did not say its SDK is missing: ${JSON.stringify(claude).slice(0, 2_000)}`);
    }
    console.log("smoke: the Claude adapter answered and said the SDK is not installed");
  }
  if (profile) await seedLinuxProfile(socket, address);
  socket.close();
  child.removeAllListeners("exit");
  // Closing its standard input stops it, as the app's exit does.
  child.stdin.end();
  const code = await new Promise((resolve) => child.on("exit", resolve));
  if (code !== 0) fail(`tern-server stopped with ${code}`);
  if (profile) {
    // The desktop smoke supplies its own fake Claude through PATH.
    for (const name of shellProfiles) fs.unlinkSync(path.join(home, name));
  }
  clearTimeout(deadline);
  console.log("smoke: tern-server stopped");
}

async function checkWeb(address) {
  const origin = `http://${address}`;
  const headers = { accept: "text/html" };
  const request = (route, options) => fetch(new URL(route, origin), { headers, ...options });
  const root = await request("/");
  const index = await root.text();
  const policy = root.headers.get("content-security-policy") ?? "";
  if (!root.ok || !root.headers.get("content-type")?.startsWith("text/html") ||
      root.headers.get("cache-control") !== "no-store" ||
      root.headers.get("x-content-type-options") !== "nosniff" ||
      !policy.split(";").some((directive) => directive.trim() === "connect-src 'self'") ||
      !policy.split(";").some((directive) => directive.trim() === "script-src 'self' 'wasm-unsafe-eval'")) {
    fail("the bundled web entry did not answer with its HTML and security headers");
  }
  const files = [...index.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((match) => match[1]);
  for (const [suffix, type] of [[".js", "text/javascript"], [".css", "text/css"]]) {
    const file = files.find((url) => url.endsWith(suffix));
    if (!file) fail(`the bundled web entry has no ${suffix} asset`);
    const asset = await request(file);
    if (!asset.ok || !asset.headers.get("content-type")?.startsWith(type) ||
        asset.headers.get("cache-control") !== "public, max-age=31536000, immutable" ||
        !(await asset.arrayBuffer()).byteLength) {
      fail(`the bundled asset did not answer at ${file}`);
    }
    await checkEncodings(file);
  }
  if (process.env.TERN_WEB_STATE === "1") await checkModule();
  /** Each form of a file goes to who takes it, and all are the same file. `fetch` reads them. */
  async function checkEncodings(file) {
    const whole = Buffer.from(await (await get(file, "identity")).arrayBuffer());
    for (const [accepted, encoding] of [["gzip, deflate, br", "br"], ["gzip", "gzip"], ["identity", null]]) {
      const answer = await get(file, accepted);
      const same = whole.equals(Buffer.from(await answer.arrayBuffer()));
      if (answer.headers.get("content-encoding") !== encoding ||
          answer.headers.get("vary") !== "Accept-Encoding" || !same) {
        fail(`${file} did not come as ${encoding ?? "it is"} for Accept-Encoding: ${accepted}`);
      }
    }
  }

  function get(file, encodings) {
    return request(file, { headers: { "accept-encoding": encodings } });
  }

  async function checkModule() {
    const page = await (await request("/state.html")).text();
    const script = /src="(\/assets\/state-[^"]+\.js)"/.exec(page)?.[1];
    if (!script) fail("the bundled web client has no page for the desktop's rules");
    const file = /\/assets\/tern_web_bg-[\w-]+\.wasm/.exec(await (await request(script)).text())?.[0];
    if (!file) fail(`${script} names no module`);
    const answer = await get(file, "gzip");
    // This asks for the type a browser does.
    await WebAssembly.compileStreaming(answer).catch((error) => fail(`${file} did not compile: ${error}`));
    await checkEncodings(file);
    console.log("smoke: the desktop's rules came as a module that compiles");
  }

  const navigation = await request("/projects/smoke/thread");
  if (!navigation.ok || await navigation.text() !== index) fail("SPA navigation did not load the entry");

  for (const [route, status, method] of [
    ["/assets/missing.js", 404],
    ["/.vite/manifest.json", 404],
    ["/api/missing", 404],
    ["/api/orchestration/threads/smoke/history", 401],
    ["/oauth/token", 404],
    ["/api/auth/websocket-ticket/rpc", 401, "POST"],
    ["/ws", 401],
  ]) {
    const response = await request(route, { method });
    if (response.status !== status) fail(`${route} answered ${response.status}, expected ${status}`);
    await response.arrayBuffer();
  }
  for (const name of ["tern", "t3"]) {
    const descriptor = await request(`/.well-known/${name}/environment`);
    if (!descriptor.ok || !(await descriptor.json()).environmentId) {
      fail(`the ${name} descriptor did not answer on the web listener`);
    }
  }
  console.log("smoke: the bundled web client and existing server routes answered");
}

/** Puts the SDK package folder `folder` where tern-server installs it, returning its version, or
 * `undefined` without one. */
function installSdk(folder) {
  if (folder === undefined || folder === "") return undefined;
  const manifest = JSON.parse(fs.readFileSync(path.join(folder, "package.json"), "utf8"));
  if (manifest.name !== "@anthropic-ai/claude-agent-sdk") {
    throw new Error(`${folder} is not the Claude Agent SDK's package folder`);
  }
  fs.cpSync(folder, path.join(base, "tools", "claude-agent-sdk", manifest.version), { recursive: true });
  return manifest.version;
}

function call(socket, id, tag, payload) {
  return new Promise((resolve) => {
    function onMessage(event) {
      const messages = [JSON.parse(event.data)].flat();
      for (const message of messages) {
        if (message._tag === "Ping") socket.send(JSON.stringify({ _tag: "Pong" }));
        if (message._tag === "Exit" && message.requestId === id) {
          socket.removeEventListener("message", onMessage);
          resolve(message.exit);
        }
      }
    }
    socket.addEventListener("message", onMessage);
    socket.send(JSON.stringify({ _tag: "Request", id, tag, payload, headers: [] }));
  });
}

async function seedLinuxProfile(socket, address) {
  async function success(id, tag, payload) {
    const reply = await call(socket, id, tag, payload);
    if (reply?._tag !== "Success") fail(`could not seed the Linux profile via ${tag}`);
    return reply.value;
  }
  const workspaceRoot = path.join(scratch, "project");
  fs.mkdirSync(workspaceRoot);
  await success("2", "projects.mutate", {
    type: "project.create", commandId: "fixture-project", projectId: "package-check",
    title: "Linux package check", workspaceRoot,
  });
  await success("3", "orchestration.dispatchCommand", {
    type: "thread.create", commandId: "fixture-thread", threadId: "package-check-thread",
    projectId: "package-check", title: "Stored Linux thread", createdBy: "user", creationSource: "web",
    modelSelection: { instanceId: "claudeAgent", model: "fake" }, runtimeMode: "approval-required",
    interactionMode: "default", branch: null, worktreePath: null,
  });
  const body = "Stored Linux attachment";
  const upload = await success("4", "attachments.createUploadUrl", {
    type: "file", name: "package-check.txt", mimeType: "text/plain", sizeBytes: Buffer.byteLength(body),
  });
  const response = await fetch(new URL(upload.relativeUrl, `http://${address}`), { method: "POST", body });
  if (!response.ok) fail(`could not write the Linux profile attachment: HTTP ${response.status}`);
  fs.writeFileSync(path.join(profile, "settings.json"), JSON.stringify({
    appearance: "dark", localServerPort: 3774, localServersDismissed: ["ws://127.0.0.1:3773"],
  }));
  console.log("smoke: seeded an existing Linux profile with a thread, attachment and settings");
}

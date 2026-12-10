// Checks a packed Claude adapter (`scripts/bundle-bridge.sh`): the folder holds exactly the files
// it should (bin.mjs, a compiled file in dist/ for each source in bridge/src, the SDK's package
// folder alone in node_modules, package.json, LICENSE and NOTICE), and `node <pack>/bin.mjs
// claude-adapter`, run with the Node running this check, answers `initialize` with the pinned SDK
// version and exits on `shutdown`. Prints the pack's size.
//
// It runs on Node 18.14, the SDK's floor, so CI can hold the adapter to it.
//
// usage: node bridge/scripts/check-pack.mjs <packed adapter>
import * as ChildProcess from "node:child_process";
import * as Fs from "node:fs";
import * as Os from "node:os";
import * as Path from "node:path";
import * as Readline from "node:readline";
import { fileURLToPath, pathToFileURL } from "node:url";

const out = process.argv[2];
if (!out) {
  console.error("usage: node bridge/scripts/check-pack.mjs <packed adapter>");
  process.exit(2);
}
const bridge = Path.dirname(Path.dirname(fileURLToPath(import.meta.url)));
const SDK = "node_modules/@anthropic-ai/claude-agent-sdk";
const failures = [];

/** Every file under `dir`, as paths relative to `base` with `/` between parts. */
function files(dir, base = dir) {
  const found = [];
  for (const entry of Fs.readdirSync(dir, { withFileTypes: true })) {
    const path = Path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...files(path, base));
    else found.push(Path.relative(base, path).split(Path.sep).join("/"));
  }
  return found;
}

// The files outside the SDK's folder, which come from tern.
const expected = new Set([
  "bin.mjs",
  "package.json",
  "LICENSE",
  "NOTICE",
  ...files(Path.join(bridge, "src"))
    .filter((file) => file.endsWith(".ts"))
    .map((file) => `dist/${file.replace(/\.ts$/, ".js")}`),
]);
const packed = files(out);
const ours = packed.filter((file) => !file.startsWith(`${SDK}/`));
for (const file of ours) {
  if (!expected.has(file)) failures.push(`${file} should not be in the pack`);
}
for (const file of expected) {
  if (!ours.includes(file)) failures.push(`${file} is missing from the pack`);
}
// The SDK's folder as npm installed it, with its terms; nothing else in node_modules.
for (const file of ["package.json", "sdk.mjs", "LICENSE.md", "README.md"]) {
  if (!packed.includes(`${SDK}/${file}`)) failures.push(`${SDK}/${file} is missing from the pack`);
}
const pinned = JSON.parse(Fs.readFileSync(Path.join(bridge, "package.json"), "utf8")).dependencies[
  "@anthropic-ai/claude-agent-sdk"
];
let sdkVersion;
try {
  sdkVersion = JSON.parse(Fs.readFileSync(Path.join(out, SDK, "package.json"), "utf8")).version;
} catch {
  // Reported above.
}
if (sdkVersion !== undefined && sdkVersion !== pinned) {
  failures.push(`the pack holds SDK ${sdkVersion}; bridge/package.json pins ${pinned}`);
}
if (failures.length > 0) {
  for (const failure of failures) console.error(failure);
  process.exit(1);
}

/** Runs the pack's adapter as tern-server does and checks its handshake. */
async function handshake() {
  const { CLAUDE_PROTOCOL_VERSION } = await import(
    pathToFileURL(Path.join(out, "dist/claude/protocol.js")).href
  );
  // Away from the pack, so nothing resolves from the folder it starts in.
  const cwd = Fs.mkdtempSync(Path.join(Os.tmpdir(), "tern-pack-check-"));
  const child = ChildProcess.spawn(process.execPath, [Path.join(out, "bin.mjs"), "claude-adapter"], {
    cwd,
    stdio: ["pipe", "pipe", "inherit"],
  });
  // "close" comes after the last line it wrote was read.
  const exited = new Promise((resolve) => child.once("close", (code, signal) => resolve({ code, signal })));
  const answers = new Map();
  const waiting = new Map();
  Readline.createInterface({ input: child.stdout }).on("line", (line) => {
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      failures.push(`the adapter wrote a line that is not JSON: ${line}`);
      return;
    }
    const resolve = waiting.get(message.id);
    if (resolve === undefined) answers.set(message.id, message);
    else resolve(message);
  });
  const request = (id, method, params, timeoutMs) => {
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    return new Promise((resolve, reject) => {
      if (answers.has(id)) return resolve(answers.get(id));
      const timer = setTimeout(() => reject(new Error(`no answer to ${method} in ${timeoutMs / 1000} s`)), timeoutMs);
      waiting.set(id, (message) => {
        clearTimeout(timer);
        resolve(message);
      });
      exited.then(({ code, signal }) => {
        clearTimeout(timer);
        reject(new Error(`the adapter exited (${signal ?? code}) before it answered ${method}`));
      });
    });
  };
  try {
    const started = Date.now();
    const init = await request(1, "initialize", { protocolVersion: CLAUDE_PROTOCOL_VERSION }, 30_000);
    const elapsed = Date.now() - started;
    if (init.error !== undefined) throw new Error(`initialize failed: ${JSON.stringify(init.error)}`);
    const { protocolVersion, sdkVersion: reported } = init.result ?? {};
    if (protocolVersion !== CLAUDE_PROTOCOL_VERSION || reported !== pinned) {
      throw new Error(
        `initialize answered ${JSON.stringify(init.result)}; expected protocol ${CLAUDE_PROTOCOL_VERSION} and SDK ${pinned}`,
      );
    }
    const shutdown = await request(2, "shutdown", {}, 10_000);
    if (shutdown.error !== undefined) throw new Error(`shutdown failed: ${JSON.stringify(shutdown.error)}`);
    const timeout = new Promise((resolve) => setTimeout(() => resolve(undefined), 10_000).unref());
    const exit = await Promise.race([exited, timeout]);
    if (exit === undefined) throw new Error("the adapter did not exit within 10 s of shutdown");
    if (exit.code !== 0) throw new Error(`the adapter exited with ${exit.signal ?? exit.code} on shutdown`);
    return elapsed;
  } finally {
    child.kill("SIGKILL");
    Fs.rmSync(cwd, { recursive: true, force: true });
  }
}

/** The entry refuses a command it does not know, naming the ones it takes. */
function refusesUnknown() {
  const run = ChildProcess.spawnSync(process.execPath, [Path.join(out, "bin.mjs"), "serve"], {
    encoding: "utf8",
    timeout: 30_000,
  });
  if (run.status !== 2 || !run.stderr.includes("claude-adapter")) {
    throw new Error(`bin.mjs serve exited with ${run.status} and wrote ${JSON.stringify(run.stderr)}`);
  }
}

try {
  const elapsed = await handshake();
  refusesUnknown();
  const bytes = packed.reduce((sum, file) => sum + Fs.statSync(Path.join(out, file)).size, 0);
  console.log(
    `the packed Claude adapter holds the expected ${packed.length} files (${(bytes / 1e6).toFixed(1)} MB) ` +
      `and answered initialize with SDK ${pinned} on Node ${process.versions.node} in ${elapsed} ms`,
  );
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(1);
}

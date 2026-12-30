// tern's browser tab, worked through the probe (`crates/preview-view/examples/browser_probe`), which reads a
// request a line and answers each.
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import * as readline from "node:readline";
import { finish, freePort, run, start, strangerTo, tried, until } from "./program.mjs";

/// The probe in a bundle like tern's, with tern's own `Info.plist` under another identifier, signed
/// as tern is. WebKit reads there what the app may ask for, such as the camera.
function bundled(program, scratch) {
  const script = fs.readFileSync(new URL("../bundle-macos.sh", import.meta.url), "utf8");
  let plist = /<<PLIST\n([^]*?\n)PLIST\n/.exec(script)?.[1] ?? "";
  const set = (key, value) => {
    const entry = new RegExp(`(<key>${key}</key>\\s*<string>)[^<]*`);
    // Under tern's own identifier the probe would use what the person's tern keeps.
    if (!entry.test(plist)) throw new Error(`scripts/bundle-macos.sh writes no ${key} that this can find, so the probe has no bundle like tern's.`);
    plist = plist.replace(entry, `$1${value}`);
  };
  set("CFBundleIdentifier", "io.github.terndotdev.browser-probe");
  set("CFBundleName", "browser_probe");
  set("CFBundleExecutable", "browser_probe");
  set("CFBundleShortVersionString", "0");
  set("CFBundleVersion", "0");
  const app = path.join(scratch, "browser_probe.app");
  const own = path.join(app, "Contents/MacOS/browser_probe");
  fs.mkdirSync(path.dirname(own), { recursive: true });
  fs.copyFileSync(program, own, fs.constants.COPYFILE_FICLONE);
  fs.writeFileSync(path.join(app, "Contents/Info.plist"), plist);
  const entitlements = fileURLToPath(new URL("../tern.entitlements", import.meta.url));
  run("codesign", "--force", "--options", "runtime", "--entitlements", entitlements, "--sign", "-", app);
  return own;
}

/// Starts the bundle as the Finder starts tern. A program that another one starts may do what that one
/// was allowed, and a runner's shell was allowed the microphone, for one. `open` ends when it does.
/// It hands on no pipe of its own, so the two it is given have a name.
function opened(scratch, args, env) {
  const [input, output] = ["input", "output"].map((name) => path.join(scratch, `${name}-${Date.now()}`));
  run("mkfifo", input, output);
  // Nor does it hand on this program's environment, so it gets what a stranger's differs by.
  const own = Object.entries(env).filter(([name, value]) => name.startsWith("TERN_") || process.env[name] !== value);
  const child = start("open", [
    "-n", "-W", "-a", path.join(scratch, "browser_probe.app"), "--stdin", input, "--stdout", output,
    ...own.flatMap(([name, value]) => ["--env", `${name}=${value}`]), "--args", ...args,
  ], { stdio: ["ignore", "ignore", "inherit"] });
  // Opening such a pipe waits for its other end, and Node never exits while it waits for one that an
  // app which did not start left closed. So a `cat` holds each, and ends with this program.
  const writes = start("sh", ["-c", 'exec cat > "$0"', input]);
  return { child, input: writes.stdin, output: start("cat", [output]).stdout };
}

/// Where Windows keeps the switches of an app's WebView2 for everyone on the computer.
const POLICY = String.raw`HKLM\SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments`;

/// Tells WebView2 its `switches`, or none. It reads them from its environment, but not in a program an
/// administrator runs, as everything on a runner is. There it reads the machine's policy alone, which
/// only an administrator can write, so for anyone else this does nothing and the environment counts.
/// https://learn.microsoft.com/microsoft-edge/webview2/concepts/webview-features-flags
function tellWebView2(switches) {
  if (process.platform !== "win32") return;
  const value = [POLICY, "/v", "browser_probe.exe"];
  tried("reg", switches ? ["add", ...value, "/d", switches.join(" "), "/f"] : ["delete", ...value, "/f"]);
}
process.on("exit", () => tellWebView2());

export class Tab {
  presses = true;

  /// `keep` lets its pages store something, and shows its window.
  constructor(program, { scratch, certificate, keep }) {
    this.program = process.platform === "darwin" ? bundled(program, scratch) : program;
    this.scratch = scratch;
    this.certificate = certificate;
    this.keep = keep;
  }

  async start({ trusted }) {
    const args = [];
    if (this.keep) args.push("--keep");
    // WebView2 is Chromium, so it takes Chromium's switches. The made-up camera and microphone are
    // for a runner that has none. The probe makes up WebKitGTK's.
    const switches = ["--use-fake-device-for-media-stream"];
    if (process.platform === "win32") {
      this.devTools = await freePort();
      switches.push(`--remote-debugging-port=${this.devTools}`);
    }
    if (trusted) {
      const file = path.join(this.scratch, "certificate.pem");
      fs.writeFileSync(file, this.certificate.cert);
      args.push("--trust", file);
      switches.push(`--ignore-certificate-errors-spki-list=${this.certificate.spki}`);
    }
    this.waiting = new Map();
    this.asked = 0;
    tellWebView2(switches);
    const env = strangerTo(this.scratch, { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: switches.join(" ") });
    // On a person's Mac it is started plainly, so it shows in the Dock not even for a moment.
    if (process.platform === "darwin" && this.keep) {
      const { child, input, output } = opened(this.scratch, args, env);
      Object.assign(this, { child, input, output });
    } else {
      const child = start(this.program, args, { env });
      Object.assign(this, { child, input: child.stdin, output: child.stdout });
    }
    // Its own end says why, and a write to it then only fails.
    this.input.on("error", () => {});
    const ready = new Promise((resolve) => this.waiting.set("ready", resolve));
    readline.createInterface({ input: this.output }).on("line", (line) => {
      // A library of the system's can say something of its own there.
      if (!line.startsWith("{")) return console.error(line);
      const said = JSON.parse(line);
      const id = said.ready ? "ready" : said.id;
      this.waiting.get(id)?.(said);
      this.waiting.delete(id);
    });
    const { engine } = await this.answered(ready, 60_000);
    this.version = engine ?? undefined;
    // WebKit puts a page to sleep whose window never shows, and then nothing it waits for comes.
    if (!this.keep) this.waking = setInterval(() => this.evaluate("0").catch(() => {}), 1000);
  }

  async answered(answer, limit) {
    let timer;
    const late = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`The tab did not answer in ${limit / 1000} s.`)), limit);
    });
    const ended = this.child.ended.then((why) => {
      throw new Error(`The probe stopped before it answered: ${why}.`);
    });
    try {
      return await Promise.race([answer, ended, late]);
    } finally {
      clearTimeout(timer);
    }
  }

  async ask(request) {
    const id = ++this.asked;
    const answer = new Promise((resolve) => this.waiting.set(id, resolve));
    this.input.write(`${JSON.stringify({ id, ...request })}\n`);
    const { ok, error } = await this.answered(answer, 30_000);
    if (error) throw new Error(error);
    return ok;
  }

  open(url) {
    return this.ask({ do: "open", url });
  }

  /// Presses as an agent does, which WebKit takes for a person's press. WebView2 takes it as tern
  /// says, so there its DevTools press as a person: what a person gets is what is measured.
  async press(selector) {
    await this.ask({ do: "focus" });
    if (this.devTools) return pressInDevTools(this.devTools, selector);
    return this.ask({ do: "press", locator: selector });
  }

  /// Closes the tab, and opens another once nothing is left of it.
  async newTab() {
    await this.ask({ do: "close" });
    // WebView2 can end with its last tab, and with it what it keeps in memory alone. When it stays,
    // so it does for a person who opens a tab again.
    await this.ended(10_000).catch(() => {});
    return this.ask({ do: "newTab" });
  }

  /// Waits until WebView2's own processes are gone. Chromium holds this file as long as it runs.
  ended(limit) {
    const lock = path.join(this.scratch, "local/tern/preview/EBWebView/lockfile");
    return until(() => !fs.existsSync(lock), limit, "WebView2 did not end with the tab.");
  }

  evaluate(script) {
    return this.ask({ do: "evaluate", script });
  }

  async where() {
    return (await this.ask({ do: "state" })).url ?? "nowhere";
  }

  /// Closes what the page opened, so the next case starts with the tab alone.
  tidy() {
    return this.ask({ do: "tidy" });
  }

  async quit() {
    clearInterval(this.waking);
    // The end of its input ends it as quitting tern does.
    this.input?.end();
    await finish(this.child);
    // WebView2's own processes stay a little longer, and another start with other switches fails
    // until they are gone.
    await this.ended(30_000);
  }
}

/// Presses what `selector` finds in the one page of the Chromium that listens on `port`, by its
/// DevTools protocol, as a person's press.
async function pressInDevTools(port, selector) {
  const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(10_000) })).json();
  const page = targets.find(({ type }) => type === "page");
  if (!page) throw new Error("WebView2's DevTools have no page.");
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  try {
    const answer = new Promise((resolve, reject) => {
      socket.onmessage = ({ data }) => resolve(JSON.parse(data));
      socket.onerror = () => reject(new Error("WebView2's DevTools did not take the press."));
      setTimeout(reject, 10_000, new Error("WebView2's DevTools did not answer in 10 s.")).unref();
    });
    socket.onopen = () => {
      const expression = `document.querySelector(${JSON.stringify(selector)}).click()`;
      socket.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression, userGesture: true } }));
    };
    const { error, result } = await answer;
    const why = error?.message ?? result.exceptionDetails?.exception?.description;
    if (why) throw new Error(`WebView2's DevTools could not press: ${why}`);
  } finally {
    socket.close();
  }
}

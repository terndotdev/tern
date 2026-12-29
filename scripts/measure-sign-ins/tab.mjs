// tern's browser tab, worked through the probe (`crates/preview-view/examples/browser_probe`), which reads a
// request a line and answers each.
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";
import { finish, start, strangerTo, until } from "./program.mjs";

export class Tab {
  presses = true;
  trusts = true;

  /// `keep` lets its pages store something, and shows its window.
  constructor(program, { scratch, certificate, keep }) {
    this.program = program;
    this.scratch = scratch;
    this.certificate = certificate;
    this.keep = keep;
  }

  async start({ trusted }) {
    const args = [];
    if (this.keep) args.push("--keep");
    // WebView2 is Chromium, so it takes Chromium's switches. The made-up camera and microphone are
    // for a runner that has none. The probe does the same for the other engines.
    const switches = ["--use-fake-device-for-media-stream"];
    if (trusted) {
      const file = path.join(this.scratch, "certificate.pem");
      fs.writeFileSync(file, this.certificate.cert);
      args.push("--trust", file);
      switches.push(`--ignore-certificate-errors-spki-list=${this.certificate.spki}`);
    }
    this.waiting = new Map();
    this.asked = 0;
    this.child = start(this.program, args, {
      env: strangerTo(this.scratch, { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: switches.join(" ") }),
    });
    const ready = new Promise((resolve) => this.waiting.set("ready", resolve));
    readline.createInterface({ input: this.child.stdout }).on("line", (line) => {
      // A library of the system's can say something of its own there.
      if (!line.startsWith("{")) return console.error(line);
      const said = JSON.parse(line);
      const id = said.ready ? "ready" : said.id;
      this.waiting.get(id)?.(said);
      this.waiting.delete(id);
    });
    const { engine } = await this.answered(ready, 60_000);
    this.version = engine ?? undefined;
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
    this.child.stdin.write(`${JSON.stringify({ id, ...request })}\n`);
    const { ok, error } = await this.answered(answer, 30_000);
    if (error) throw new Error(error);
    return ok;
  }

  open(url) {
    return this.ask({ do: "open", url });
  }

  press(selector) {
    return this.ask({ do: "press", locator: selector });
  }

  newTab() {
    return this.ask({ do: "newTab" });
  }

  evaluate(script) {
    return this.ask({ do: "evaluate", script });
  }

  async where() {
    return (await this.ask({ do: "state" })).url ?? "nowhere";
  }

  /// tern opens no window of its own, so there is none to close.
  async tidy() {}

  async quit() {
    // The end of its input ends it as quitting tern does.
    this.child.stdin.end();
    await finish(this.child);
    // WebView2's own processes stay a little longer, and another start with other switches fails
    // until they are gone. Chromium holds this file as long as it runs.
    const lock = path.join(this.scratch, "local/tern/preview/EBWebView/lockfile");
    await until(() => !fs.existsSync(lock), 30_000, "WebView2 did not end with the tab.");
  }
}

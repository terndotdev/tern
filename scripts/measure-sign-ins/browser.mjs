// The browsers beside the tab. A program works one through its WebDriver
// (https://www.w3.org/TR/webdriver2/), which is JSON over HTTP, so it needs no package. A browser
// that WebDriver starts apart from its usual self, as Safari and GNOME Web do, is also started as a
// person starts it (`Launched`), where the site's page works by itself.
import * as path from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { finish, freePort, run, start, strangerTo, tried, until } from "./program.mjs";

const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";

// A Chromium's switches: its own profile, no first run, and the made-up camera and microphone the
// tab gets as well. ChromeDriver lets every window open unless told not to.
const chromium = (options, extra = {}) => ({ profile, certificate, trusted }) => ({
  [options]: {
    args: [
      `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check",
      "--use-fake-device-for-media-stream",
      ...(trusted ? [`--ignore-certificate-errors-spki-list=${certificate.spki}`] : []),
    ],
    excludeSwitches: ["disable-popup-blocking"],
    // ChromeDriver also says yes for the person when a page asks for the location. 3 is to ask.
    prefs: { "profile.default_content_setting_values.geolocation": 3 },
  },
  ...extra,
});

const BROWSERS = {
  chrome: {
    label: "Chrome", browserName: "chrome", driver: "chromedriver", folder: "CHROMEWEBDRIVER",
    capabilities: chromium("goog:chromeOptions"),
  },
  edge: {
    label: "Edge", browserName: "MicrosoftEdge", driver: "msedgedriver", folder: "EDGEWEBDRIVER",
    capabilities: chromium("ms:edgeOptions"),
  },
  safari: {
    label: "Safari", browserName: "Safari", driver: "safaridriver",
    capabilities: ({ trusted }) => (trusted ? { acceptInsecureCerts: true } : {}),
    launch: (url) => run("open", "-a", "Safari", url),
    // Until it is gone, or the next start finds the one before and nothing was restarted.
    async leave() {
      // 1 says that there is none. Anything else is no answer.
      const gone = () => tried("pgrep", ["-x", "Safari"], 10_000).status === 1;
      const quit = tried("osascript", ["-e", 'tell application "Safari" to quit'], 30_000);
      // A question on the screen can keep it from quitting, or macOS the script from asking.
      if (quit.status !== 0) tried("pkill", ["-x", "Safari"], 10_000);
      await until(gone, 30_000, "Safari did not quit.");
    },
  },
  "gnome-web": {
    label: "GNOME Web", driver: "WebKitWebDriver",
    capabilities: ({ trusted }) => ({
      acceptInsecureCerts: trusted,
      "webkitgtk:browserOptions": { binary: "epiphany", args: ["--automation-mode"] },
    }),
    program: "epiphany",
  },
};

export const NAMES = Object.keys(BROWSERS);

/// The browser `name` as a person has it and as a program works it, which is one for a Chromium.
export function browser(name, options) {
  const about = BROWSERS[name];
  const driven = new Driven(about, options);
  const launched = about.launch || about.program ? new Launched(about, options) : driven;
  return { name: about.label, person: launched, worked: driven };
}

class Driven {
  presses = true;

  constructor(about, { scratch, certificate }) {
    this.about = about;
    this.scratch = scratch;
    this.certificate = certificate;
    this.url = "";
  }

  /// What a person started of the browser can still be on its way out, and then GNOME Web ends as
  /// soon as it starts. So a session that was not made is tried again.
  async start(how) {
    for (let left = 2; ; left -= 1) {
      try {
        return await this.startOnce(how);
      } catch (error) {
        if (left === 0 || !error.message.startsWith("session not created")) throw error;
        console.error(`${this.about.label} did not start, so it is tried again: ${error.message}`);
        await this.quit();
        await pause(5_000);
      }
    }
  }

  async startOnce({ trusted }) {
    this.url = "";
    const { driver, folder, browserName, capabilities } = this.about;
    const port = await freePort();
    const program = folder && process.env[folder] ? path.join(process.env[folder], driver) : driver;
    this.child = start(program, driver === "safaridriver" ? ["-p", String(port)] : [`--port=${port}`], {
      stdio: ["ignore", "ignore", "inherit"],
      // Safari finds nothing of itself in another home, and Chrome and Edge do not start in one on
      // Windows. All but Safari have a profile of their own either way.
      env: browserName === "Safari" || process.platform === "win32" ? process.env : strangerTo(this.scratch),
    });
    this.url = `http://127.0.0.1:${port}`;
    let ended;
    this.child.ended.then((why) => (ended = why));
    await until(() => {
      if (ended) throw new Error(`${driver} did not start: ${ended}.`);
      return fetch(`${this.url}/status`, { signal: AbortSignal.timeout(5_000) }).then((answer) => answer.ok, () => false);
    }, 30_000, `${driver} did not start in 30 s.`);
    const profile = path.join(this.scratch, "profile");
    const session = await this.ask("POST", "/session", {
      capabilities: {
        alwaysMatch: {
          browserName, timeouts: { implicit: 10_000, pageLoad: 30_000 },
          ...capabilities({ profile, certificate: this.certificate, trusted }),
        },
      },
    });
    this.url += `/session/${session.sessionId}`;
    this.version = session.capabilities.browserVersion;
    this.tab = await this.ask("GET", "/window");
  }

  async ask(method, to, body) {
    const answer = await fetch(this.url + to, {
      method,
      headers: { "content-type": "application/json" },
      body: method === "POST" ? JSON.stringify(body ?? {}) : undefined,
      // The first start of a browser on a runner takes a while.
      signal: AbortSignal.timeout(120_000),
    });
    const { value } = await answer.json();
    if (!answer.ok) throw new Error(`${value?.error}: ${value?.message?.split("\n")[0]}`);
    return value;
  }

  open(url) {
    return this.ask("POST", "/url", { url });
  }

  async press(selector) {
    const found = await this.ask("POST", "/element", { using: "css selector", value: selector });
    try {
      await this.ask("POST", `/element/${found[ELEMENT]}/click`);
    } catch (error) {
      if (!error.message.startsWith("unsupported operation")) throw error;
      // WebKitWebDriver cannot move a pointer in every GNOME Web, but it can run a script there.
      await this.evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`);
    }
  }

  /// The new tab comes first, since a browser ends with its last one.
  async newTab() {
    const { handle } = await this.ask("POST", "/window/new", { type: "tab" });
    await this.ask("DELETE", "/window");
    this.tab = handle;
    await this.ask("POST", "/window", { handle });
  }

  evaluate(script) {
    return this.ask("POST", "/execute/sync", { script: `return (${script});`, args: [] });
  }

  where() {
    return this.ask("GET", "/url");
  }

  /// Closes the windows and tabs that the page opened.
  async tidy() {
    for (const handle of await this.ask("GET", "/window/handles")) {
      if (handle === this.tab) continue;
      try {
        await this.ask("POST", "/window", { handle });
        await this.ask("DELETE", "/window");
      } catch (error) {
        // It closed by itself meanwhile, as a sign-in's window does.
        if (!error.message.startsWith("no such window")) throw error;
      }
    }
    await this.ask("POST", "/window", { handle: this.tab });
  }

  async quit() {
    try {
      // Without a session there is no browser to end.
      if (this.url.includes("/session/")) await this.ask("DELETE", "");
    } catch (error) {
      // GNOME Web goes without an answer. What was measured is not worse for it.
      console.error(`${this.about.label} did not end its session: ${error.message}`);
    } finally {
      this.child?.kill();
      await finish(this.child);
    }
  }
}

class Launched {
  presses = false;

  constructor(about, { scratch }) {
    this.about = about;
    this.scratch = scratch;
  }

  async start() {}

  /// Opens `url` in the browser that runs, or starts it there.
  async open(url) {
    const { launch, program } = this.about;
    if (launch) return launch(url);
    const child = start(program, [url], { stdio: ["ignore", "ignore", "inherit"], env: strangerTo(this.scratch) });
    // One started while it runs hands it the address and ends.
    this.child ??= child;
  }

  async where() {
    return "a page this program cannot see";
  }

  async quit() {
    if (this.about.leave) return this.about.leave();
    // It quits on SIGTERM as it does on Quit.
    this.child?.kill("SIGTERM");
    await finish(this.child);
    this.child = undefined;
  }
}

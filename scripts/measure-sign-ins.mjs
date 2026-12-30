// Measures what tern's browser tab does with CORS, cookies, sign-ins, storage and questions, beside
// the system's own browsers, on the test site (sign-in-site.mjs), and prints a table
// (docs/browser-sign-in.md).
//
//   scripts/cargo-slot cargo build -p tern-preview-view --example browser_probe --locked
//   node scripts/measure-sign-ins.mjs --probe <target folder>/debug/examples/browser_probe
//
// On a person's computer that measures the tab alone, on macOS, with a window that does not show
// and pages that store nothing. The rest stores where the person's own browser does, puts questions
// on the screen, writes the clipboard and works Safari, so it needs a computer to throw away: a CI
// runner, or one that `--disposable` says is.
//
// usage: node scripts/measure-sign-ins.mjs [--probe <program>] [--browsers <name,...>] [--only <case,...>]
//            [--disposable] [--lan <origin> --port <first of four>] [--google] [--json <file>]
//        node scripts/measure-sign-ins.mjs --table <file>...
// --browsers: chrome, edge, safari and gnome-web, each with its WebDriver installed.
// --lan names an address of the local network that something else forwards to the site's API, on the
// second of its ports. The site itself listens on loopback alone.
// --google opens Google's sign-in page as well, once, and signs in to nothing.
// --json keeps the results, and --table makes one table of any number of such files.
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { parseArgs } from "node:util";
import { NAMES, browser } from "./measure-sign-ins/browser.mjs";
import { run } from "./measure-sign-ins/program.mjs";
import { Tab } from "./measure-sign-ins/tab.mjs";
import { OUTSIDE, table } from "./measure-sign-ins/table.mjs";
import { CASES, triedOn, withNeeds } from "./sign-in-site/page/cases.mjs";
import { startSite } from "./sign-in-site/site.mjs";

/// How long one case may take: the longest lets a press pass and then waits for a window, 16 s.
const LIMIT = 30_000;
// What Google's OAuth playground opens, so Google sees an app it knows and answers as it would.
const GOOGLE = `https://accounts.google.com/o/oauth2/v2/auth?${new URLSearchParams({
  client_id: "407408718192.apps.googleusercontent.com",
  redirect_uri: "https://developers.google.com/oauthplayground",
  response_type: "code", scope: "email",
})}`;

function stop(message) {
  console.error(message);
  process.exit(2);
}

/// Whether this runs on a CI runner, which is thrown away after. `CI` alone can be set by hand to say
/// that it is not one.
const onRunner = () => process.env.CI === "true" || process.env.GITHUB_ACTIONS === "true";

function argumentsGiven() {
  const list = (text) => text?.split(",").filter(Boolean);
  let given;
  try {
    given = parseArgs({
      allowPositionals: true,
      options: {
        probe: { type: "string" }, browsers: { type: "string", default: "" }, only: { type: "string" },
        disposable: { type: "boolean", default: onRunner() }, lan: { type: "string" }, port: { type: "string" },
        google: { type: "boolean", default: false }, json: { type: "string" }, table: { type: "boolean", default: false },
      },
    });
  } catch (error) {
    stop(error.message);
  }
  const { values, positionals } = given;
  if (values.table) return { table: positionals };
  const browsers = list(values.browsers);
  const unknown = browsers.find((name) => !NAMES.includes(name));
  if (unknown) stop(`${unknown} is not one of ${NAMES.join(", ")}.`);
  const only = list(values.only);
  const missing = only?.find((id) => ![...CASES, ...OUTSIDE].some((it) => it.id === id));
  if (missing) stop(`${missing} is not a case. They are in scripts/sign-in-site/page/cases.mjs.`);
  if (!values.probe && browsers.length === 0) stop("Pass --probe, --browsers or both.");
  if (!values.disposable && (browsers.length > 0 || values.google || process.platform !== "darwin")) {
    stop("This stores and asks where the person's own browser does. Pass --disposable on a computer to throw away, such as a CI runner. "
      + "Elsewhere only macOS measures, the tab alone: pass --probe and nothing else.");
  }
  const first = Number(values.port ?? 0);
  if (!Number.isInteger(first) || first < 0 || first > 65_532) stop(`${values.port} is not a port with three more after it.`);
  return { ...values, browsers, only: only && withNeeds(only), ports: [0, 1, 2, 3].map((next) => first && first + next) };
}

function system() {
  if (process.platform === "darwin") return `macOS ${run("sw_vers", "-productVersion")}`;
  if (process.platform === "linux") {
    const { PRETTY_NAME } = Object.fromEntries(
      fs.readFileSync("/etc/os-release", "utf8").split("\n").map((line) => line.replaceAll('"', "").split("=")),
    );
    return `Linux (${PRETTY_NAME})`;
  }
  return `Windows ${os.release()}`;
}

/// Tries every case on `subject` and answers what came of each. One that could not be tried says so.
async function measure(subject, { site, disposable, only, google }) {
  const { name, person, worked } = subject;
  const results = site.results(name);
  const key = (scheme, id) => `${scheme}:${id}`;
  const wanted = (scheme, test) =>
    CASES.filter((it) => triedOn(it, scheme) && test(it) && (disposable || !it.asks) && (only?.includes(it.id) ?? true)).map((it) => it.id);
  const note = (scheme, id, ok, said, detail) => site.record(name, key(scheme, id), { ok, said, detail });
  const wants = (id) => only?.includes(id) ?? true;

  /// Waits for what comes of a case, and says where the browser was when nothing does. It fails
  /// when the browser is not there any more, and then the rest is not measured.
  async function settle(driver, scheme, id, error) {
    if (await site.result(name, key(scheme, id), LIMIT)) return true;
    const at = readable(await driver.where());
    // A page that did not open or was not pressed did nothing, whatever the browser would allow.
    if (error && at === "the app") note(scheme, id, null, "not measured: the page did not open, or nothing pressed its button", error);
    else note(scheme, id, false, `nothing came back, with the tab at ${at}`, error);
    return false;
  }

  function readable(address) {
    const { http, https } = site.origins;
    for (const { app, port, other } of [http, https]) {
      if (address.startsWith(app)) return "the app";
      if (address.startsWith(port) || address.startsWith(other)) return "the other site";
    }
    return address.split("?")[0];
  }

  /// The page does these by itself. When one never ends, the page is opened again for the rest.
  async function alone(driver, scheme, ids) {
    let left = ids;
    while (left.length > 0) {
      const error = await driver.open(site.page(scheme, name, left)).then(() => undefined, (failure) => failure.message);
      let done = 0;
      while (done < left.length && (await settle(driver, scheme, left[done], error))) done += 1;
      left = left.slice(done + 1);
    }
  }

  async function pressed(driver, scheme, ids) {
    for (const id of ids) {
      // Only this page knows the id of the passkey it just made.
      if (id === "passkey-use" && !results[key(scheme, "passkey")]?.ok) {
        note(scheme, id, null, "not tried: no passkey was made");
        continue;
      }
      let error;
      try {
        if (id !== "passkey-use") await driver.open(site.page(scheme, name));
        await driver.press(`#try-${id}`);
      } catch (failure) {
        error = failure.message;
      }
      await settle(driver, scheme, id, error);
      await driver.tidy();
    }
  }

  /// What `driver` does with the pages of `scheme`, from its start to its end.
  async function through(driver, scheme, { trusted, presses, stays }) {
    const started = { trusted };
    try {
      await driver.start(started);
      await alone(driver, scheme, wanted(scheme, (it) => !it.press && !it.by && !it.asks));
      if (stays && driver.presses && wants("kept-tab")) {
        await driver.newTab();
        await alone(driver, scheme, ["kept-tab"]);
      }
      if (stays && wants("kept-restart")) {
        await driver.quit();
        await driver.start(started);
        await alone(driver, scheme, ["kept-restart"]);
      }
      if (presses) await pressed(driver, scheme, wanted(scheme, (it) => it.press));
      // In the browser as a person starts it: WebDriver answers for the camera and the microphone.
      // Each on a page of its own, since one that still waits would hold up the next.
      for (const id of wanted(scheme, (it) => it.asks && !it.press)) await alone(driver, scheme, [id]);
      if (!trusted) await untrusted(driver);
    } finally {
      await driver.quit();
    }
  }

  /// A page the browser cannot trust, in the browser as a person starts it: Safari's WebDriver lets
  /// any certificate through.
  async function untrusted(driver) {
    if (!wants("certificate")) return;
    // In a run of its own, whose page says that it came by the one thing it does.
    const apart = `${name}, untrusted`;
    const error = await driver.open(site.page("https", apart, ["cors-port"])).then(() => undefined, (failure) => failure.message);
    if (/certificate/i.test(error)) return note("https", "certificate", false, "refused", error);
    if (await site.result(apart, "https:cors-port", LIMIT)) return note("https", "certificate", true, "opened");
    const title = driver.presses ? await driver.evaluate("document.title").catch(() => undefined) : undefined;
    note("https", "certificate", false, title ? `"${title}" came in its place` : "did not open by itself", error);
  }

  /// Google's sign-in page, as far as it opens.
  async function googles(driver) {
    if (!google || !wants("google")) return;
    const error = await driver.open(GOOGLE).then(() => undefined, (failure) => failure.message);
    const text = String(await driver.evaluate("document.body.innerText.slice(0, 2000)").catch((failure) => failure.message)).replaceAll(/\s+/g, " ");
    const detail = [error, text.slice(0, 300)].filter(Boolean).join("; ");
    if (/disallowed_useragent|may not be secure|access blocked/i.test(text)) return note("http", "google", false, "refused", detail);
    if (/email or phone/i.test(text)) return note("http", "google", true, "opened, and asks who signs in", detail);
    note("http", "google", null, "opened something else", detail);
  }

  const failures = { http: [], https: [] };
  const part = async (scheme, what) => {
    try {
      await what();
    } catch (error) {
      failures[scheme].push(error.message);
      console.error(`${name}, ${scheme}: ${error.message}`);
    }
  };
  const same = person === worked;
  await part("http", () => through(person, "http", { trusted: false, presses: same, stays: disposable }));
  await part("http", async () => {
    try {
      await worked.start({ trusted: false });
      if (!same) await pressed(worked, "http", wanted("http", (it) => it.press));
      await googles(worked);
    } finally {
      await worked.quit();
    }
  });
  await part("https", () => through(worked, "https", { trusted: true, presses: true, stays: disposable && same }));

  function reason(it, scheme) {
    if (!disposable && (it.asks || it.by)) return "it takes a computer to throw away";
    if (it.by && !same && scheme === "https") return "under WebDriver it starts with nothing kept";
    if (it.id === "kept-tab" && !same) return "no program closes a tab of it as a person has it";
    return "the browser did not start, or stopped before it";
  }
  for (const scheme of ["http", "https"]) {
    for (const it of [...CASES, ...OUTSIDE]) {
      if (!triedOn(it, scheme) || !wants(it.id) || results[key(scheme, it.id)]) continue;
      // Nobody asked for it, and another run may have it.
      if (it.id === "google" && !google) continue;
      note(scheme, it.id, null, `not measured: ${reason(it, scheme)}`, failures[scheme].join("; ") || undefined);
    }
  }
  return { name, version: person.version ?? worked.version, results };
}

async function main() {
  const options = argumentsGiven();
  if (options.table) {
    process.stdout.write(table(options.table.flatMap((file) => JSON.parse(fs.readFileSync(file, "utf8")))));
    return;
  }
  const scratch = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "tern-sign-ins-")));
  const site = await startSite({ ports: options.ports, lan: options.lan });
  process.on("SIGINT", () => process.exit(130));
  process.on("SIGTERM", () => process.exit(143));
  process.on("exit", () => {
    try {
      // A browser that was just killed can hold a file of its profile a moment longer.
      fs.rmSync(scratch, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    } catch (error) {
      console.error(`Could not remove ${scratch}: ${error.message}. Delete it by hand.`);
    }
  });
  const folder = (name) => {
    const made = path.join(scratch, name);
    fs.mkdirSync(made);
    return made;
  };
  const subjects = [];
  const { certificate } = site;
  if (options.probe) {
    const tab = new Tab(path.resolve(options.probe), { scratch: folder("tab"), certificate, keep: options.disposable });
    subjects.push({ name: "tern", person: tab, worked: tab });
  }
  for (const name of options.browsers) subjects.push(browser(name, { scratch: folder(name), certificate }));

  const measured = [];
  const on = { system: system(), date: new Date().toISOString().slice(0, 10) };
  for (const subject of subjects) measured.push({ ...on, ...(await measure(subject, { ...options, site })) });
  site.close();
  if (options.json) fs.writeFileSync(options.json, `${JSON.stringify(measured, null, 2)}\n`);
  process.stdout.write(table(measured));
}

await main();
process.exit(0);

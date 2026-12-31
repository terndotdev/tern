// Runs the ten steps on one system, says how each went, and leaves nothing running however that
// is. What failed is told in the same words on every system.
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import { within } from "./client.mjs";
import { Profile } from "./profile.mjs";
import { Scenario, present } from "./scenario.mjs";

/** Seconds all ten steps have together. They take two or three minutes, and whoever starts this
 * gives it longer, so it always gets to say what it waited for and to keep the logs. */
const ALL = 12 * 60;
/** What a session, a pairing code or a signed URL looks like, in case one is printed that nobody
 * told `Secrets` of: two long parts in base64url with a dot between them. */
const SIGNED = /[\w-]{24,}\.[\w-]{24,}/g;
const LONGEST_LOG = 2_000_000;

/** Takes the credentials and the computer's name out of what is shown. */
export class Secrets {
  #known = new Map();

  constructor(computer = os.hostname()) {
    // A shell's prompt shows the name up to its first dot.
    for (const name of [computer, computer.split(".")[0]]) this.#known.set(name, "<computer>");
  }

  add(secret) {
    this.#known.set(secret, "<credential>");
  }

  remove(text) {
    let clean = text;
    for (const [secret, name] of this.#known) {
      const literal = secret.replaceAll(/[^\w\s-]/g, "\\$&");
      if (secret !== "") clean = clean.replaceAll(new RegExp(literal, "gi"), name);
    }
    return clean.replaceAll(SIGNED, "<credential>");
  }
}

/** Uses the packages on `system`, and returns whether every step passed. `logs` is a folder that
 * gets the app's and the server's logs when one did not. */
export async function run({ system, packages, version, sdk, logs, say = console.log }) {
  // What is installed already is the person's own, and the last step removes it.
  const there = present(system).join(", ");
  if (there !== "") {
    say(`smoke: tern is installed here already (${there}). Run this on a fresh computer.`);
    return false;
  }
  const secrets = new Secrets();
  const tell = (text) => say(secrets.remove(text));
  let passed = true;
  let profile;
  let scenario;
  /** Whether `act` went well. What went wrong is told. */
  const attempt = async (what, act) => {
    try {
      await act();
      return true;
    } catch (error) {
      passed = false;
      const ended = scenario?.app?.ended();
      const app = ended === undefined ? "" : ` (the app ${ended})`;
      tell(`smoke: ${system.name}: ${what} failed: ${error.message}${app}`);
      return false;
    }
  };

  await attempt("making the scratch profile", () => {
    profile = new Profile();
    profile.fill(system);
    const secret = (value) => secrets.add(value);
    scenario = new Scenario({ system, profile, packages, version, sdk, secret });
  });
  const steps = scenario?.steps() ?? [];
  const deadline = Date.now() + ALL * 1_000;
  for (const [index, [title, act]] of steps.entries()) {
    const what = `step ${index + 1} of ${steps.length} (${title})`;
    const started = Date.now();
    const left = Math.max(0, Math.round((deadline - started) / 1_000));
    const whole = `the step to end, which is all that is left of the ${ALL} s for every step`;
    if (!(await attempt(what, () => within(whole, left, act())))) break;
    const took = ((Date.now() - started) / 1_000).toFixed(1);
    tell(`smoke: ${system.name}: ${what} passed in ${took} s`);
  }

  scenario?.client?.close();
  await attempt("ending what the app started", () => scenario?.processes?.end());
  if (!passed) {
    await attempt("keeping the logs", () => {
      if (profile !== undefined) keepLogs(profile, logs, secrets);
      tell(`smoke: the app's and the server's logs are in ${logs}`);
    });
    await attempt("uninstalling after the failure", async () => {
      if (present(system).length > 0) await system.uninstall();
    });
  }
  await attempt("removing the scratch profile", () => profile?.remove());
  return passed;
}

/** Copies the ends of the logs, without credentials and without a line for each frame. */
function keepLogs(profile, logs, secrets) {
  fs.mkdirSync(logs, { recursive: true });
  for (const file of [path.join(profile.scratch, "tern.log"), profile.log]) {
    const name = path.basename(file);
    let text = `There is no ${name}.\n`;
    if (fs.existsSync(file)) {
      const lines = fs.readFileSync(file, "utf8").split("\n");
      text = lines.filter((line) => !/^tern-(frame|span) /.test(line)).join("\n");
    }
    fs.writeFileSync(path.join(logs, name), secrets.remove(text.slice(-LONGEST_LOG)));
  }
}

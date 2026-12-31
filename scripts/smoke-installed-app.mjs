// Installs tern from its package on a fresh computer, uses it as a person does and removes it, in
// ten steps that are the same on macOS, Linux and Windows (scripts/installed-app/scenario.mjs;
// docs/ci.md, "The installed app scenario").
//
// It installs into the system and removes what it installed, so it runs only on a computer made
// for it, such as a CI runner, and stops where tern is installed already. tern itself runs on a
// scratch profile with TERN_KEYCHAIN=off, and a stand-in for Claude Code answers.
//
// usage: node scripts/smoke-installed-app.mjs --disposable-computer
//          --package <what ships> --older <the same programs under a lower version>
//          --version <version of the package> --sdk <the Claude Agent SDK's package folder>
//          --logs <folder for the logs of a failure>
//
// scripts/check-macos-installation.sh, scripts/check-linux-installation.sh and the job of
// release-windows.yml run it.
import * as path from "node:path";
import { parseArgs } from "node:util";

import { run } from "./installed-app/run.mjs";

const SYSTEMS = { darwin: "macos", linux: "linux", win32: "windows" };
const PATHS = ["package", "older", "sdk", "logs"];

const text = { type: "string" };
const { values } = parseArgs({
  options: {
    "disposable-computer": { type: "boolean" },
    ...Object.fromEntries([...PATHS, "version"].map((name) => [name, text])),
  },
});
const missing = ["disposable-computer", ...PATHS, "version"].filter((name) => !values[name]);
if (missing.length > 0) {
  console.error(`smoke: pass ${missing.map((name) => `--${name}`).join(", ")}`);
  process.exit(2);
}
const [current, older, sdk, logs] = PATHS.map((name) => path.resolve(values[name]));
const system = await import(`./installed-app/${SYSTEMS[process.platform]}.mjs`);
const passed = await run({
  system,
  packages: { current, older },
  version: values.version,
  sdk,
  logs,
});
process.exit(passed ? 0 : 1);

// TEMPORARY, not part of the change: breaks each step on purpose and checks that it is caught there.
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { parseArgs } from "node:util";

import { answer } from "./answer.mjs";
import { run } from "./run.mjs";

const { values } = parseArgs({
  options: Object.fromEntries(
    ["package", "older", "version", "sdk", "logs"].map((name) => [name, { type: "string" }]),
  ),
});
const own = await import(
  `./${{ darwin: "macos", linux: "linux", win32: "windows" }[process.platform]}.mjs`
);
const LINUX = process.platform === "linux";
const write = (file, text) =>
  LINUX ? answer("sudo", ["-n", "tee", file], { input: text }) : fs.writeFileSync(file, text);
const edit = (file, from, to) => {
  const text = fs.readFileSync(file, "utf8");
  if (!text.includes(from)) throw new Error(`nothing to break in ${file}`);
  fs.writeFileSync(file, text.replace(from, () => to));
};
const find = (name) => {
  const [folder] = own.installed();
  const found = fs.readdirSync(folder, { recursive: true }).find((file) => file.endsWith(name));
  return path.join(folder, found);
};

const BREAKS = [
  [1, "the package ships tern-fake-bridge", "ships"],
  [1, "the package's tern-server does not run", "server"],
  [2, "the adapter ends at once", "adapter"],
  [3, "the server's settings cannot be written", "settings"],
  [4, "the agent never answers", "silent"],
  [5, "no worktree can be made", "worktree"],
  [6, "the terminal's command prints nothing", "terminal"],
  [7, "the turn ends before it is stopped", "turn"],
  [8, "a process of the app outlives it", "left"],
  [8, "the app is killed instead of quitting", "killed"],
  [9, "the attachment is gone after the upgrade", "attachment"],
  [10, "uninstalling removes the settings", "data"],
];

function broken(kind) {
  let folders;
  let programs;
  let planted;
  let installs = 0;
  return {
    ...own,
    folders(home, env) {
      folders = own.folders(home, env);
      if (kind === "settings") {
        const file = path.join(folders.data, "server", "userdata", "settings.json");
        fs.mkdirSync(path.join(file, "x"), { recursive: true });
      }
      if (kind === "worktree") {
        fs.mkdirSync(path.join(home, ".tern"), { recursive: true });
        fs.writeFileSync(path.join(home, ".tern", "worktrees"), "");
      }
      return folders;
    },
    addClaude(folder) {
      programs = folder;
      const claude = path.join(folder, "fake-claude.mjs");
      const start = "async function run(text) {";
      if (kind === "silent") edit(claude, start, `${start}\n  return;`);
      if (kind === "turn") edit(claude, 'text.includes("never finish")', "false");
      if (kind === "terminal") {
        fs.writeFileSync(path.join(folder, "terminal.mjs"), "setInterval(() => {}, 1000);\n");
      }
      own.addClaude(folder);
    },
    async install(file) {
      await own.install(file);
      installs += 1;
      if (kind === "ships") {
        planted = path.join(path.dirname(find("bin.mjs")), "tern-fake-bridge");
        write(planted, "");
      }
      if (kind === "server") {
        write(find(process.platform === "win32" ? "tern-server.exe" : "tern-server"), "exit 1\n");
      }
      if (kind === "adapter") write(find(path.join("bridge", "bin.mjs")), "process.exit(1);\n");
      if (kind === "attachment" && installs === 3) {
        fs.rmSync(path.join(folders.data, "server", "userdata", "attachments"), { recursive: true });
      }
    },
    async uninstall() {
      if (planted !== undefined) {
        if (LINUX) answer("sudo", ["-n", "rm", planted]);
        else fs.rmSync(planted);
        planted = undefined;
      }
      await own.uninstall();
      if (kind === "data" && installs === 3) fs.rmSync(path.join(folders.config, "settings.json"));
    },
    quit(pid) {
      if (kind === "killed") return process.kill(pid, "SIGKILL");
      if (kind === "left") {
        const file = path.join(programs, "left.mjs");
        fs.writeFileSync(file, "setInterval(() => {}, 1000);\n");
        spawn(own.node(), [file], { detached: true, stdio: "ignore" }).unref();
      }
      return own.quit(pid);
    },
  };
}

let missed = 0;
for (const [step, title, kind] of BREAKS) {
  const said = [];
  const passed = await run({
    system: broken(kind),
    packages: { current: path.resolve(values.package), older: path.resolve(values.older) },
    version: values.version,
    sdk: path.resolve(values.sdk),
    logs: path.resolve(values.logs),
    say: (line) => said.push(line),
  });
  const failure = said.find((line) => line.includes("failed: ")) ?? "nothing failed";
  const caught = !passed && failure.includes(`: step ${step} of 10 (`);
  // What follows the failure, such as a cleanup that failed too, is a defect as well.
  const more = said.slice(said.indexOf(failure) + 1).filter((line) => line.includes("failed: "));
  if (!caught || more.length > 0) missed += 1;
  const verdict = caught ? `caught at step ${step}` : "NOT CAUGHT THERE";
  console.log(`break: ${title}: ${verdict}: ${[failure, ...more].join(" || ").slice(0, 700)}`);
}
process.exit(missed === 0 ? 0 : 1);

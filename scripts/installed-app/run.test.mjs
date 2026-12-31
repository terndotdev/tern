// What the scenario decides without an app: whose processes it ends, what it takes out of the
// logs, and what it says and leaves when a step fails. The steps themselves run on the packages
// (docs/ci.md, "The installed app scenario"). scripts/test_installed_app.py runs this.
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { after, test } from "node:test";

import { until } from "./client.mjs";
import * as linux from "./linux.mjs";
import * as macos from "./macos.mjs";
import { Processes, running, tree } from "./processes.mjs";
import { Secrets, run } from "./run.mjs";
import { readProcesses } from "./unix.mjs";
import * as windows from "./windows.mjs";

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "tern-check-test-"));
after(() => fs.rmSync(scratch, { recursive: true }));

const one = (pid, parent, started, command = `program ${pid}`) => ({
  pid,
  parent,
  started: started * 1_000,
  command,
});
const pids = (processes) => processes.map(({ pid }) => pid);

test("the app's processes are those it started, directly or through another", () => {
  const all = [one(5, 4, 30), one(1, 0, 0), one(3, 1, 10), one(4, 3, 20), one(9, 1, 5)];
  assert.deepEqual(pids(tree(all, 3)), [3, 4, 5]);
  assert.deepEqual(tree(all, 7), []);
});

test("a program older than its supposed parent is not the app's", () => {
  // Windows names the parent by an id that was given out again since.
  const all = [one(3, 1, 100), one(4, 3, 10), one(5, 4, 200), one(6, 3, 99)];
  assert.deepEqual(pids(tree(all, 3)), [3, 6]);
});

test("a program that got the id of one that ended does not count as it", () => {
  const known = [one(3, 1, 10), one(4, 3, 10), one(5, 3, 10)];
  const now = [one(3, 1, 11), one(4, 1, 500), one(5, 1, 10, "another")];
  assert.deepEqual(pids(running(known, now)), [3]);
});

test("ps is read without the processes that already ended", () => {
  const listed = [
    "    1     0 Ss   Wed Dec 23 01:28:30 2026     /sbin/launchd",
    "  302     1 S+   Thu Jan  1 07:05:09 2026     /a folder/tern-server --own /a b",
    "  303   302 Z    Thu Jan  1 07:05:09 2026     [node] <defunct>",
    "",
  ];
  assert.deepEqual(readProcesses(listed.join("\n")), [
    { pid: 1, parent: 0, started: Date.parse("Dec 23 01:28:30 2026"), command: "/sbin/launchd" },
    {
      pid: 302,
      parent: 1,
      started: Date.parse("Jan 1 07:05:09 2026"),
      command: "/a folder/tern-server --own /a b",
    },
  ]);
});

test("neither a credential nor the computer's name is shown", () => {
  const secrets = new Secrets("Mac-17.local");
  secrets.add("AB+D-1234");
  const token = `${"a".repeat(40)}.${"B-_9".repeat(10)}`;
  const text = `runner@Mac-17 % AB+D-1234 on MAC-17.LOCAL /ws?token=${token} v1.20261231.1`;
  assert.equal(
    secrets.remove(text),
    "runner@<computer> % <credential> on <computer> /ws?token=<credential> v1.20261231.1",
  );
});

test("a wait that is not met says for what, how long and what there was", async () => {
  const waited = until("an answer", 0.3, (saw) => {
    saw({ turns: ["running"] });
    return false;
  });
  await assert.rejects(waited, {
    message: 'waited 0.3 s for an answer, and saw {"turns":["running"]}',
  });
});

test("once the app ended, whatever has its id is not ended with it", () => {
  const all = [one(3, 1, 10, "another"), one(4, 3, 20), one(9, 1, 5, "/tmp/scratch/agent")];
  let ended;
  const seen = new Processes({ processes: () => all }, { pid: 3, ended: () => ended }, [
    "/tmp/scratch",
  ]);
  ended = "ended with 0";
  assert.deepEqual(seen.look(), []);
  assert.deepEqual(pids(seen.left()), [9]);
});

test("every system does each thing the scenario asks of one", () => {
  const does = (system) => Object.keys(system).sort();
  assert.deepEqual(does(linux), does(macos));
  assert.deepEqual(does(windows), does(macos));
});

/** A system whose package is a folder with `files` in it. */
function system(name, files) {
  const folder = path.join(scratch, name, "installed");
  return {
    name,
    keeps: [],
    addClaude: () => {},
    programs: () => ["/usr/bin", "/bin"],
    folders: (home) => ({ data: path.join(home, "data"), config: path.join(home, "config") }),
    installed: () => [folder],
    install: () => {
      fs.mkdirSync(folder, { recursive: true });
      for (const file of files) fs.writeFileSync(path.join(folder, file), "");
    },
    uninstall: () => fs.rmSync(folder, { recursive: true }),
    version: () => "2",
    command: () => [path.join(folder, "tern")],
  };
}

async function use(tested, version = "2") {
  const said = [];
  const logs = path.join(scratch, tested.name, "logs");
  const packages = { current: "/packages/tern-2", older: "/packages/tern-1" };
  const say = (line) => said.push(line);
  const passed = await run({ system: tested, packages, version, sdk: scratch, logs, say });
  return { passed, said, logs };
}

test("a package that ships what stands in for an agent stops at the first step", async () => {
  const tested = system("One", ["tern", "tern-fake-bridge.exe"]);
  const { passed, said, logs } = await use(tested);
  assert.equal(passed, false);
  const start = "smoke: One: step 1 of 10 (Install the package and start the app) failed: ";
  assert.ok(said[0].startsWith(`${start}the package ships `), said[0]);
  assert.match(said[0], /tern-fake-bridge\.exe$/);
  assert.equal(said.length, 2, "no other step ran");
  assert.deepEqual(fs.readdirSync(logs).sort(), ["tern-server.log", "tern.log"]);
  assert.equal(fs.existsSync(tested.installed()[0]), false, "it is uninstalled");
});

test("an app that does not start fails its step with the reason", async () => {
  const { passed, said } = await use(system("Two", ["readme"]));
  assert.equal(passed, false);
  assert.match(said[0], /failed: the app did not start: .*ENOENT/);
});

test("a profile that cannot be made is told like a step, and leaves nothing", async () => {
  const tested = system("Five", ["tern"]);
  let made;
  tested.addClaude = (folder) => {
    made = folder;
    throw new Error("rustc failed");
  };
  const { passed, said } = await use(tested);
  assert.equal(passed, false);
  assert.equal(said[0], "smoke: Five: making the scratch profile failed: rustc failed");
  assert.equal(fs.existsSync(made), false);
});

test("a package of another version is refused", async () => {
  const { said } = await use(system("Three", ["tern"]), "3");
  assert.match(said[0], /failed: tern-2 installed version 2, not 3$/);
});

test("a tern that is installed already is left alone", async () => {
  const tested = system("Four", ["tern"]);
  tested.install();
  const { passed, said } = await use(tested);
  assert.equal(passed, false);
  assert.match(said[0], /tern is installed here already/);
  assert.equal(fs.existsSync(path.join(tested.installed()[0], "tern")), true);
});

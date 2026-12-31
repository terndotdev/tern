// The processes the app started, and whether they still run. A system lists its own
// (`system.processes()`), each as `{ pid, parent, started, command }` with `started` in
// milliseconds.

import { until } from "./client.mjs";

const KILLED = 20;
/** How far apart two readings of one process's start may be: `ps` counts whole seconds. */
const APART = 2_000;

/** The process `root` and all it started. */
export function tree(processes, root) {
  const found = processes.filter(({ pid }) => pid === root);
  for (const parent of found) {
    for (const each of processes) {
      // Windows keeps the id of a parent that ended, which another program may have by now. That
      // one started later than its supposed child.
      const child = each.parent === parent.pid && each.started + APART >= parent.started;
      if (child && !found.includes(each)) found.push(each);
    }
  }
  return found;
}

/** Those of `known` that are still in `processes`. The system may have given the id of one that
 * ended to another program. */
export function running(known, processes) {
  return known.filter((one) =>
    processes.some(
      ({ pid, started, command }) =>
        pid === one.pid && command === one.command && Math.abs(started - one.started) <= APART,
    ),
  );
}

/** What runs because the app does: everything it started, and every process whose command names
 * one of the `folders` only this run uses, such as an agent whose parent is gone. `app` is its
 * `pid`, and `ended` which gives something once it is gone: another program may have the id
 * then. */
export class Processes {
  #system;
  #app;
  #folders;
  #known = [];

  constructor(system, app, folders) {
    this.#system = system;
    this.#app = app;
    this.#folders = folders;
  }

  /** The app and everything under it now. */
  look() {
    const all = this.#system.processes();
    const found = this.#app.ended() === undefined ? tree(all, this.#app.pid) : [];
    this.#known = this.#still(all, found);
    return found;
  }

  /** Those that still run, of all seen so far. */
  left() {
    return this.#still(this.#system.processes());
  }

  #still(all, found = []) {
    const named = all.filter(
      ({ pid, command }) =>
        pid !== process.pid && this.#folders.some((folder) => command.includes(folder)),
    );
    const listed = [...running(this.#known, all), ...found, ...named];
    return [...new Map(listed.map((one) => [one.pid, one])).values()];
  }

  /** Ends whatever still runs, with what it started since the last look. */
  async end() {
    this.look();
    for (const { pid } of this.left()) {
      try {
        process.kill(pid, "SIGKILL");
      } catch {
        // It ended by itself meanwhile, or is found below.
      }
    }
    await until("what the app started to end once killed", KILLED, (saw) => {
      const left = this.left();
      saw(left.map(({ command }) => command));
      return left.length === 0;
    });
  }
}

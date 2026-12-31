// Runs a program of the system's and gives what it printed.
import { spawnSync } from "node:child_process";
import * as path from "node:path";

/** Runs `program` to its end and returns what it printed. */
export function answer(program, args, options = {}) {
  const ran = spawnSync(program, args, {
    encoding: "utf8",
    timeout: 180_000,
    maxBuffer: 64 * 1024 * 1024,
    windowsHide: true,
    ...options,
  });
  if (ran.status !== 0) {
    const why = ran.error?.message ?? (ran.stderr || ran.stdout || `it ended with ${ran.status}`);
    const command = [path.basename(program), args[0]].join(" ").trim();
    throw new Error(`${command} failed: ${why.trim().slice(-1_500)}`);
  }
  return ran.stdout;
}

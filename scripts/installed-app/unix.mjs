// What macOS and Linux do alike.
import * as fs from "node:fs";
import * as path from "node:path";

import { answer } from "./answer.mjs";

/** Puts a `claude` in the folder that runs the fake beside it. */
export function addClaude(folder) {
  const script = `#!/bin/sh\nexec node "${path.join(folder, "fake-claude.mjs")}" "$@"\n`;
  fs.writeFileSync(path.join(folder, "claude"), script, { mode: 0o755 });
}

export function processes() {
  const columns = "pid=,ppid=,stat=,lstart=,args=";
  const env = { ...process.env, LC_ALL: "C" };
  return readProcesses(answer("ps", ["-A", "-ww", "-o", columns], { env }));
}

/** The lines of `ps`, without the processes that ended and wait for their parent to notice. */
export function readProcesses(listed) {
  const line = /^\s*(\d+)\s+(\d+)\s+(\S+)\s+\w+ (\w+\s+\d+ [\d:]+ \d+)\s+(.*)$/;
  return listed.split("\n").flatMap((text) => {
    const [, pid, parent, state, started, command] = line.exec(text) ?? [];
    if (pid === undefined || state.startsWith("Z")) return [];
    return [{ pid: Number(pid), parent: Number(parent), started: Date.parse(started), command }];
  });
}

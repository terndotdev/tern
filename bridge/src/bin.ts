// The Claude adapter's entry. `claude-adapter` runs the adapter for tern-server (`claude/main.ts`),
// and `claude-history` its session file reads in another Claude home, which the adapter runs in a
// child of itself (`claude/history.ts`).

const USAGE = "usage: bin claude-adapter | bin claude-history <method> <params>\n";

const command = process.argv[2];
if (command === "claude-adapter") {
  await import("./claude/main.ts");
} else if (command === "claude-history") {
  const { runHistoryCommand } = await import("./claude/history.ts");
  await runHistoryCommand(process.argv.slice(3));
} else {
  process.stderr.write(
    command === undefined ? USAGE : `unknown command ${JSON.stringify(command)}; ${USAGE}`,
  );
  process.exit(2);
}

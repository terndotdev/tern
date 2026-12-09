// The packed bridge's entry. Upstream's code starts helpers by running its
// own entry again with a subcommand (the Cursor SDK worker,
// the ACP agents' MCP stdio bridge, Codex's managed token), as upstream's
// `apps/server/src/binMain.ts` dispatches them. `claude-adapter` runs tern's
// Claude adapter (`claude/main.ts`) and `claude-history` its session file
// reads in another Claude home; anything else runs the bridge.

const command = process.argv[2];
const { extendConnectionAttemptTimeout, ignoreMacosTypeOfServiceEinval } = await import(
  "#upstream/apps/server/src/outboundHttp.ts"
);
ignoreMacosTypeOfServiceEinval();
extendConnectionAttemptTimeout();

if (command === "__managed-chatgpt-token") {
  const { runManagedChatGptTokenCli } = await import("#upstream/apps/server/src/cli/managedChatGptToken.ts");
  await runManagedChatGptTokenCli(process.argv.slice(3));
} else if (command === "acp-mcp-bridge" || command === "acp-mcp-call") {
  const { runAcpMcpCliFastPath } = await import("#upstream/apps/server/src/mcp/AcpMcpStdioBridge.ts");
  await runAcpMcpCliFastPath(command, process.argv.slice(3));
} else if (command === "claude-adapter") {
  await import("./claude/main.ts");
} else if (command === "claude-history") {
  const { runHistoryCommand } = await import("./claude/history.ts");
  await runHistoryCommand(process.argv.slice(3));
} else if (command === "__cursor-sdk-worker") {
  const [NodeServices, { runCursorSdkWorker }] = await Promise.all([
    import("@effect/platform-node/NodeServices"),
    import("@t3tools/provider-cursor/server/worker"),
  ]);
  await runCursorSdkWorker(NodeServices.layer);
} else {
  await import("./main.ts");
}

// The Claude adapter's pipe: what `tern-server-claude` (`crates/server-claude/src/pipe`) and this
// program say to each other, over the bridge's framing (`../protocol.ts`). Keep the two in step
// and bump CLAUDE_PROTOCOL_VERSION in both with any change to a method.
//
// Rust builds every option and decides everything; this side only runs
// `@anthropic-ai/claude-agent-sdk` and forwards what it reports (`docs/bridge-to-rust.md`,
// "Where the Node adapter's protocol ends").

export const CLAUDE_PROTOCOL_VERSION = 2;

/** Requests tern-server sends. */
export const Method = {
  initialize: "initialize",
  shutdown: "shutdown",
  probe: "claude.probe",
  settings: "claude.settings",
  queryStart: "query.start",
  queryInput: "query.input",
  queryControl: "query.control",
  queryClose: "query.close",
  sessionMessages: "sessions.messages",
  sessionFork: "sessions.fork",
  subagentMessages: "sessions.subagentMessages",
} as const;

/** Notifications this side sends. */
export const Notify = {
  message: "query.message",
  ended: "query.ended",
} as const;

/** Requests this side sends, each answered with what the SDK callback returns. */
export const Ask = {
  spawned: "query.spawned",
  canUseTool: "query.canUseTool",
  elicitation: "query.elicitation",
  userDialog: "query.userDialog",
  hook: "query.hook",
} as const;

//! Wire types shared by the tern client and server.
//!
//! Ported from `upstream/packages/contracts`. A type lands here only when the
//! client or server needs it, so the crate grows with the port instead of
//! mirroring the whole TypeScript package up front.

pub mod activity;
pub mod attachments;
pub mod backup;
pub mod command;
pub mod context_links;
pub mod coordination;
pub mod device;
pub mod diff;
pub mod editor;
pub mod filesystem;
pub mod git;
pub mod global_skills;
pub mod hooks;
pub mod ids;
pub mod issue_list;
pub mod limits;
pub mod mac_app;
pub mod mcp;
pub mod performance;
pub mod preview;
pub mod preview_automation;
pub mod project;
pub mod provider_setup;
pub mod pull_request;
pub mod pull_request_list;
pub mod rpc;
pub mod scheduled_task;
pub mod search;
pub mod server;
pub mod shell;
pub mod skills;
pub mod source_control;
pub mod terminal;
pub mod thread;
pub mod thread_links;
pub mod thread_resources;
pub mod uri;
pub mod usage;
pub mod usage_limits;
pub mod vcs;
pub mod work_board;
pub mod workflow;

/// The orchestration protocol this client speaks. The server refuses a
/// WebSocket upgrade that does not name it in `orchestrationProtocol`.
pub const ORCHESTRATION_PROTOCOL_VERSION: u32 = 2;

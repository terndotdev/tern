//! The conversation's views that stand apart from the thread view: the
//! images it shows and their menu, the chips in a sent message's text, the image viewer, code blocks, Mermaid diagrams, the marks find leaves in the text, the file
//! panel, the notice that a file could not open, the MCP servers settings
//! section, the steps the agent took, the lines a turn opens with, the
//! Markdown of answers and plans, the thread panel's context section, and the conversation's text. The thread view itself, with its rows, approvals and questions,
//! stays in the app, where it meets the composer (see `docs/crates.md`).

pub mod answers;
pub mod code_block;
pub mod context_usage;
mod desktop;
pub mod file_panel;
pub mod find_marks;
pub mod images;
pub mod markdown_style;
pub mod mcp_servers;
pub mod mermaid;
pub mod message_chips;
pub mod notice;
pub mod steps;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;
pub mod turns;
pub mod viewer;

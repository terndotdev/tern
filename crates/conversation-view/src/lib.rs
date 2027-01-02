//! The conversation's views, with the state of the open thread's
//! conversation (`conversation`): what shows in its place while it has none
//! (`blank`), the images it shows and their menu, the images a sent message
//! carries, a sent message's text with its chips, the image viewer, what is open
//! over a conversation (`over`), code blocks,
//! Mermaid diagrams, find with its bar and the marks it leaves in the text,
//! the file panel, the notice that a file could not open, the MCP servers
//! settings section, the steps the agent took, the lines a turn opens with,
//! the Markdown of answers and plans, an answer's row and what shows under a
//! message, the user's messages, the card of what a turn changed, the
//! approvals and the question the provider waits on, the notice while a usage
//! limit holds the run, the queue, a message's menu and the dialog that asks
//! how to rewind, the question before edits not saved go, the MCP sign-in
//! dialog, the status of older rows, the thread panel's context section, the
//! rows all of these show in, a side chat's tab, the rows of the settings of
//! all this (`settings`), and the conversation's text.
//! What the conversation has of the other features is [`Uses`]. The pane,
//! which holds it beside its composer and hands on what it asks of the server
//! and the window, is in the app (see `docs/crates.md`).

pub mod answers;
pub mod approvals;
pub mod blank;
pub mod changes;
pub mod chip_text;
pub mod context_usage;
pub mod conversation;
mod desktop;
pub mod file_panel;
pub mod find;
pub mod find_marks;
mod fonts;
pub mod images;
pub mod limit_banner;
pub mod mcp_servers;
pub mod mcp_sign_in;
pub mod mermaid;
pub mod message_actions;
pub mod message_chips;
pub mod message_menu;
pub mod notice;
pub mod older;
pub mod over;
pub mod question_banner;
pub mod queue;
pub mod rewind_dialog;
pub mod rows;
pub mod sent_images;
pub mod settings;
pub mod side_chat;
pub mod steps;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;
pub mod turns;
pub mod unsaved;
pub mod user_messages;
mod uses;
pub mod viewer;

pub use uses::{LinkItems, Uses};

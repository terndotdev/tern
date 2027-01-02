//! The conversation: the open thread's state as its stream builds it, what is
//! open in it with its rows in the order they are drawn, its
//! timeline and work log, messages, tool output, MCP notices, the MCP
//! servers settings' form as a draft, Markdown,
//! rewinds, questions, the chips in a user message's text, finding text in it, the messages on their way to the server, what the window has to know of it, the context meter, the image
//! viewer, links to files and where they open, links to threads, which files show as a picture, the minimap beside a file's code, the HTML images of a Markdown file, which of its code is a Mermaid diagram, when the agent may
//! have changed the thread's files, side chats, how wide it grows, the commands
//! the conversation sends, its text, and made-up MCP rows for a debug build.
//!
//! It knows nothing about the UI, so its tests run without GPUI.

pub mod command;
pub mod context;
#[cfg(debug_assertions)]
pub mod debug_mcp;
pub mod facts;
pub mod file_links;
pub mod file_open;
pub mod file_preview;
pub mod file_save;
pub mod file_saves;
pub mod find;
pub mod folder_changes;
pub mod html_images;
pub mod image_viewer;
pub mod limit_recovery;
pub mod markdown;
pub mod mcp;
pub mod mcp_servers;
pub mod mermaid;
pub mod message_context;
pub mod minimap;
pub mod open_in;
pub mod outbox;
pub mod own_tools;
pub mod questions;
pub mod reading;
pub mod rewind;
pub mod side_chat;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text;
mod thread;
pub mod timeline;
pub mod tool_output;
pub mod user_message;
pub mod width;
pub mod work_log;

pub use thread::{
    Author, Message, PendingApproval, PendingQuestions, QueuedMessage, QueuedText, RestartRetry,
    Sender, SendsNow, SentAttachment, Thread,
};

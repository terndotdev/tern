//! The composer: what it holds between messages and threads, the images and
//! files it attaches, the `@` `/` `$` menu, how a message goes to a run under
//! way, starting a new thread and moving one to another project, `/side`, and
//! the commands it sends.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod attachments;
pub mod command;
pub mod composer_attachments;
pub mod composer_menu;
pub mod dispatch;
pub mod drafts;
pub mod list_continuation;
pub mod new_thread;
pub mod relocate;
pub mod side_chat;

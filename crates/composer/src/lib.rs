//! The composer: what it holds between messages and threads, the images and
//! files it attaches, the `@` `/` `$` menu, browsing sent prompts, how a
//! message goes to a run under way, editing a queued message, starting a new
//! thread and moving one to another project, `/side`, the commands it sends, and its text.

pub mod attachments;
pub mod command;
pub mod composer_attachments;
pub mod composer_menu;
pub mod dispatch;
pub mod drafts;
pub mod history;
mod list_continuation;
pub mod markdown;
pub mod new_thread;
pub mod queued_edit;
pub mod relocate;
pub mod returned;
pub mod shown;
pub mod side_chat;
pub mod text;

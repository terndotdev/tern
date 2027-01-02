//! The scheduled tasks and workflows views: the settings section that lists
//! the active server's tasks, the form that creates and edits one, the page
//! of the server's workflow runs, their list in the app's sidebar, the dialog
//! that starts one, the bar over a step's thread, the thread panel's sections
//! for both, and their text.

pub mod content;
pub mod host;
mod pickers;
mod schedule_editor;
pub mod scheduled_tasks;
pub mod step_bar;
pub mod text;
pub mod thread_panel;
pub mod workflows;

//! What a conversation has of the other features: what they draw in its rows, what they
//! call things and what they open. The app fills it in, as no feature knows another.

use std::collections::HashMap;
use std::ops::Range;

use gpui_kit::{AnyElement, App, SharedString, Window};
use tern_conversation::file_links::LinkItem;
use tern_l10n::Locale;
use tern_protocol::ids::{RunId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::thread::{McpStartupFailure, ThreadProjection};

use crate::queue;
use crate::rows::Changes;
use crate::user_messages::ScheduleLabels;

/// Draws the switch on the notice that the text names, for this run.
pub type SwitchAccount =
    Box<dyn Fn(&SharedString, &RunId, &App) -> Option<AnyElement> + Send + Sync>;

/// The title of a scheduled task of the server on screen.
pub type TaskTitle = Box<dyn Fn(&ScheduledTaskId, &App) -> Option<String> + Send + Sync>;

/// It is made once for a conversation, and its rows share it. What needs something that the
/// window has holds its own way to it.
pub struct Uses {
    /// The lines that a turn added and removed, as the Changes tab shows them.
    pub counts: fn(u64, u64, &App) -> AnyElement,
    /// What each turn of a thread changed, by the last item it shows.
    pub changes: fn(&ThreadProjection) -> HashMap<&TurnItemId, Changes>,
    /// The switch to another Claude account on the notice of this run, which a usage limit
    /// stopped, while it stays stopped. The text names the notice.
    pub switch_account: SwitchAccount,
    /// Hides the notices that this MCP server failed to start for this, in every thread.
    pub mute_notices: fn(&str, McpStartupFailure, &mut App),
    /// The title of a thread while it is one of this server.
    pub thread_title: fn(&ThreadId, &App) -> Option<String>,
    pub open_thread: fn(ThreadId, &mut Window, &mut App),
    /// The title of a scheduled task, once the tasks are known.
    pub task_title: TaskTitle,
    pub open_scheduled_tasks: fn(&mut Window, &mut App),
    /// What the line of a schedule's prompt and its link say, as the scheduled tasks name
    /// them.
    pub schedule_labels: fn(&App) -> ScheduleLabels,
    /// A text as a message shows it: each file mention as its file's name, with where those
    /// names are in the result.
    pub show_mentions: fn(&str) -> (String, Vec<Range<usize>>),
    /// What the queue says, as the composer names it.
    pub queue: fn(&App) -> queue::Words,
    /// How large a file of this many bytes is, as the composer says it.
    pub size_label: fn(u64, Locale) -> String,
    /// Opens a link. Whether it is the other way from the user's choice is the second, which
    /// is a click with Shift on a web page or an HTML file.
    pub open_link: fn(&str, bool, &mut Window, &mut App),
    /// What the menu of a link offers.
    pub link_items: fn(&str, &App) -> Vec<LinkItem>,
    /// Does what an item of a link's menu says.
    pub act_on_link: fn(&str, LinkItem, &mut Window, &mut App),
}

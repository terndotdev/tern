//! The thread panel's automations section, as upstream's
//! `ThreadDetailsPanel` shows it: the scheduled tasks whose runs go to the
//! thread, each saying where it stands.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::shell::ThreadShell;
use tern_ui::look;

use crate::scheduled_tasks::task_state;

/// What the automations section asks of the app.
pub trait Host: Sized + 'static {
    /// Shows the scheduled tasks in the settings.
    fn show_scheduled_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// The tasks of `list` whose latest run went to `thread`, among `threads`,
/// and the summary the section's heading carries: how many there are.
/// `None` with none. A click opens them in the settings.
pub fn automations_section<H: Host>(
    list: &ScheduledTaskList,
    threads: &[ThreadShell],
    thread: &ThreadId,
    cx: &mut Context<H>,
) -> Option<(AnyElement, String)> {
    let tasks: Vec<_> = list
        .tasks
        .iter()
        .filter(|task| tern_scheduled::schedule::latest_run_thread(task, threads) == Some(thread))
        .collect();
    if tasks.is_empty() {
        return None;
    }
    let now = jiff::Timestamp::now();
    let (muted, hover) = (cx.theme().muted_foreground, cx.theme().accent);
    let rows = tasks.iter().enumerate().map(|(index, task)| {
        let state = task_state(task, now, cx);
        look::thread_panel_icon_row(
            Icon::empty().path("icons/calendar-clock.svg"),
            SharedString::from(task.title.clone()),
            cx,
        )
        .id(("thread-panel-automation", index))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(look::thread_panel_end_text(state.into(), muted))
        .on_click(cx.listener(|this, _, window, cx| this.show_scheduled_tasks(window, cx)))
    });
    let body = v_flex()
        .children(rows.collect::<Vec<_>>())
        .into_any_element();
    Some((body, tasks.len().to_string()))
}

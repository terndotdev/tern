//! The thread panel's sections for what runs in the thread by itself. The
//! automations section, as upstream's `ThreadDetailsPanel` shows it, lists the
//! scheduled tasks whose runs go to the thread, each saying where it stands.
//! The workflows section names the workflow run the thread is a step of.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_scheduled::workflows::state::Workflows;
use tern_ui::look::{self, Lucide};

use crate::scheduled_tasks::task_state;
use crate::workflows::text::t;
use crate::workflows::{marks, names, workflow_title};

/// What the automations section asks of the app.
pub trait Host: Sized + 'static {
    /// Shows the scheduled tasks in the settings.
    fn show_scheduled_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// What the workflows section and the bar over a step's thread
/// ([`crate::step_bar`]) ask of the app.
pub trait WorkflowsHost: Sized + 'static {
    /// Opens the workflow run `step` is of, with that step picked.
    fn show_workflow_step(
        &mut self,
        step: WorkflowOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// Opens the thread a step of a run works in.
    fn show_step_thread(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>);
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

/// The workflow run the thread is the step `step` of, among `workflows` of
/// the run's server, and the summary the section's heading carries: how the
/// run stands. A click opens the run at that step.
pub fn workflows_section<H: WorkflowsHost>(
    workflows: &Workflows,
    step: WorkflowOrigin,
    cx: &mut Context<H>,
) -> (AnyElement, String) {
    let text = t(cx);
    let (muted, hover) = (cx.theme().muted_foreground, cx.theme().accent);
    let run = workflows.listed(&step.run_id);
    // A run that ended long ago is not among those the server sends by
    // itself, so only its workflow's name is known.
    let names = names(&step.workflow, cx);
    let title = run.as_ref().map_or_else(
        || workflow_title(workflows, &step.workflow, cx),
        |listed| names.title(listed.run),
    );
    let label = v_flex()
        .py_1()
        .child(div().truncate().child(title.to_owned()))
        .child(
            div()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::NORMAL)
                .text_color(muted)
                .child((text.step_here)(&names.step(&step.step))),
        );
    let state = run.map(|listed| listed.state());
    let word = state.map_or("", text.state);
    let row = look::thread_panel_icon_row(Icon::new(Lucide::Workflow), label, cx)
        .id("thread-panel-workflow")
        .debug_selector(|| "thread-panel-workflow".into())
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .children(
            state
                .map(|state| look::thread_panel_end_text(word.into(), marks::run_color(state, cx))),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.show_workflow_step(step.clone(), window, cx)
        }));
    (row.into_any_element(), word.to_owned())
}

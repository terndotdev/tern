//! A server's workflow runs in the app's sidebar, where its Workflows tab shows
//! them in place of the threads: what needs the user, what is under way and
//! what ended last. Under a run are the threads its steps work in, which are on
//! no other list.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::ThreadShell;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::workflows::sidebar::{self, Folds, SidebarRun, StepThread};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Filter, Group};
use tern_ui::look::{self, Lucide};
use tern_ui::one_line::one_line;

use super::list::Words;
use super::menus::{self, Press};
use super::text::{Text, t};
use super::{edits, marks, names};
use crate::thread_panel::WorkflowsHost;

/// As high as a line of a thread's card, and with as much around both.
const LINE: f32 = 20.;
const PADDING: f32 = 8.;
/// How far a row's content starts in, less its border.
const INSET: f32 = 9.;
/// A state's icon, and the gap after it.
const ICON: f32 = 14.;
const GAP: f32 = 8.;

/// What the list asks of the app.
pub trait Host: WorkflowsHost {
    /// Opens `run` on the Workflows page.
    fn show_run(&mut self, run: WorkflowRunId, window: &mut Window, cx: &mut Context<Self>);
    /// Shows the threads of `run`, or hides them ([`Folds::set`]).
    fn unfold_run(&mut self, run: WorkflowRunId, open: bool, cx: &mut Context<Self>);
    /// Opens the Workflows page.
    fn show_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Asks for the runs again after they failed to come.
    fn reload_runs(&mut self, cx: &mut Context<Self>);
}

/// What the list shows.
pub struct Shown<'a> {
    /// What the rows' menus read from the app and ask of it.
    pub app: &'a Rc<dyn super::Host>,
    pub workflows: &'a Workflows,
    /// Every thread of the server.
    pub threads: &'a [ThreadShell],
    pub folds: &'a Folds,
    /// The run that is open on the Workflows page, which is on screen.
    pub open_run: Option<&'a WorkflowRunId>,
    /// The thread on screen, or under the page.
    pub open_thread: Option<&'a ThreadId>,
    /// The server's name, where there are several.
    pub server: Option<SharedString>,
}

/// The runs, under the way to the Workflows page.
pub fn runs<H: Host>(shown: &Shown<'_>, cx: &mut Context<H>) -> AnyElement {
    let text = t(cx);
    let workflows = shown.workflows;
    let words = words(text);
    let again = |cx: &mut Context<H>| {
        Button::new("sidebar-runs-reload")
            .debug_selector(|| "sidebar-runs-reload".into())
            .outline()
            .small()
            .label(text.try_again)
            .on_click(cx.listener(|host, _, _, cx| host.reload_runs(cx)))
    };
    let runs = sidebar::runs(workflows, shown.threads);
    let list = match workflows.standing() {
        Standing::Unsupported => nothing(text.unsupported, text.unsupported_hint, cx),
        standing if !workflows.has_runs() => {
            let again = again(cx);
            words.missing(standing, Lucide::Workflow, again, cx)
        }
        _ if runs.is_empty() => nothing(text.no_runs, text.no_runs_hint, cx),
        _ => groups(&runs, shown, cx),
    };
    let outdated = workflows.is_stale().then(|| {
        let again = again(cx).xsmall();
        words.outdated(workflows.standing(), again, cx)
    });
    v_flex()
        .size_full()
        .child(
            div()
                .flex_none()
                .px_2()
                .pt_2()
                .pb_1()
                .child(page(shown, cx)),
        )
        .children(outdated)
        .child(div().flex_1().min_h_0().child(list))
        .into_any_element()
}

fn words(text: &Text) -> Words {
    Words {
        loading: text.loading,
        offline_hint: text.offline_hint,
        unread: text.unread,
        stale: text.stale,
        updating: text.updating,
        stale_unread: text.stale_unread,
    }
}

fn nothing(title: &'static str, hint: &'static str, cx: &App) -> AnyElement {
    look::empty_state(Lucide::Workflow, title, Some(hint.into()), cx)
        .debug_selector(|| "sidebar-runs-state".into())
        .into_any_element()
}

/// The row that leads to the page, where the other runs are and new ones start.
fn page<H: Host>(shown: &Shown<'_>, cx: &mut Context<H>) -> AnyElement {
    let theme = cx.theme();
    let (muted, ring) = (theme.muted_foreground, theme.ring);
    let row = h_flex()
        .id("sidebar-workflows-page")
        .debug_selector(|| "sidebar-workflows-page".into())
        .role(Role::Button)
        .aria_label(t(cx).palette_open)
        .tab_index(0)
        .w_full()
        .h(px(28.))
        .px(px(INSET))
        .gap(px(GAP))
        .text_sm()
        .cursor_pointer();
    look::picked(row, false, cx)
        .focus_visible(move |style| style.border_color(ring))
        .child(
            Icon::new(Lucide::Workflow)
                .size(px(ICON))
                .flex_none()
                .text_color(muted),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(t(cx).palette_open),
        )
        .children(shown.server.clone().map(|server| {
            one_line("sidebar-workflows-server", server)
                .text_xs()
                .text_color(muted)
        }))
        .on_click(cx.listener(|host, _, window, cx| host.show_workflows(window, cx)))
        .into_any_element()
}

fn groups<H: Host>(runs: &[SidebarRun<'_>], shown: &Shown<'_>, cx: &mut Context<H>) -> AnyElement {
    let text = t(cx);
    let groups = [
        (Group::NeedsYou, (text.filter)(Filter::NeedsYou)),
        (Group::Running, (text.filter)(Filter::Running)),
        (Group::Ended, text.recent),
    ];
    let mut rows = Vec::new();
    for (group, name) in groups {
        let of_group: Vec<_> = runs.iter().filter(|run| run.group() == group).collect();
        if of_group.is_empty() {
            continue;
        }
        // More of them may have ended than are here.
        let count = (group != Group::Ended).then_some(of_group.len());
        rows.push(heading(name, count, cx));
        rows.extend(of_group.into_iter().map(|run| entry(run, shown, cx)));
    }
    v_flex()
        .id("sidebar-runs")
        .debug_selector(|| "sidebar-runs".into())
        .role(Role::List)
        .aria_label(text.title)
        .size_full()
        .overflow_y_scroll()
        .px_2()
        .pb_2()
        .children(rows)
        .into_any_element()
}

/// As the headings of the thread list.
fn heading(name: &'static str, count: Option<usize>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .w_full()
        .h(px(26.))
        .mt_1()
        .px_2()
        .justify_between()
        .text_xs()
        .font_medium()
        .text_color(theme.sidebar_foreground.opacity(0.7))
        .child(name)
        .children(count.map(|count| {
            div()
                .text_color(theme.muted_foreground)
                .child(count.to_string())
        }))
        .into_any_element()
}

/// A run, with the threads of its steps under it while they show.
fn entry<H: Host>(run: &SidebarRun<'_>, shown: &Shown<'_>, cx: &mut Context<H>) -> AnyElement {
    let open = run.is_open(shown.folds, shown.open_thread);
    let row = run_row(run, open, shown, cx);
    let threads = (open && !run.threads.is_empty()).then(|| {
        let rows: Vec<_> = run
            .threads
            .iter()
            .map(|thread| thread_row(thread, shown, cx))
            .collect();
        v_flex()
            .id(SharedString::from(format!("sidebar-steps-{}", run.id())))
            .role(Role::List)
            .aria_label(t(cx).step_threads)
            // The line runs down from the middle of the run's icon.
            .ml(px(INSET + ICON / 2.))
            .pl(px(GAP - 2.))
            .mb_1()
            .border_l_1()
            .border_color(cx.theme().sidebar_border)
            .children(rows)
    });
    v_flex()
        .flex_none()
        .w_full()
        .child(row)
        .children(threads)
        .into_any_element()
}

fn run_row<H: Host>(
    row: &SidebarRun<'_>,
    open: bool,
    shown: &Shown<'_>,
    cx: &mut Context<H>,
) -> AnyElement {
    let text = t(cx);
    let run = row.listed.run;
    let id = &run.run_id;
    let names = names(&run.workflow, cx);
    let theme = cx.theme();
    let (muted, ring) = (theme.muted_foreground, theme.ring);
    let state = row.state();
    let word = (text.state)(state);
    let title = names.title(run).to_owned();
    let steps = names.steps(run.current_steps.iter().map(String::as_str));
    let pinned = run.pinned_at.is_some();
    let pinned = pinned.then(|| edits::text::t(cx).pinned);
    let label = [&title, word, &steps, pinned.unwrap_or_default()];
    let label = label.into_iter().filter(|part| !part.is_empty());
    let label = label.collect::<Vec<_>>().join(". ");
    let toggle = (!row.threads.is_empty()).then(|| {
        let (icon, tip) = match open {
            true => (IconName::ChevronDown, text.hide_threads),
            false => (IconName::ChevronRight, text.show_threads),
        };
        let (selector, run) = (format!("sidebar-run-threads-{id}"), id.clone());
        let button = look::row_icon_button(SharedString::from(selector.clone()), icon, tip)
            .debug_selector(move || selector)
            .aria_expanded(open)
            .on_click(cx.listener(move |host, _, _, cx| host.unfold_run(run.clone(), !open, cx)));
        // The run under it stays where it is.
        div()
            .id("threads")
            .flex_none()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(button)
    });
    let selector = format!("sidebar-run-{id}");
    let open: Press = {
        let id = id.clone();
        Rc::new(cx.listener(move |host, _, window, cx| host.show_run(id.clone(), window, cx)))
    };
    let (app, of) = (shown.app.clone(), id.clone());
    let picked = shown.open_run == Some(id);
    let line = || h_flex().w_full().h(px(LINE)).gap(px(GAP));
    let element = v_flex()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .role(Role::ListItem)
        .aria_label(label)
        .aria_selected(picked)
        .tab_index(0)
        .w_full()
        .px(px(INSET))
        .py(px(PADDING - 1.))
        .gap_0p5()
        .cursor_pointer();
    look::picked(element, picked, cx)
        .focus_visible(move |style| style.border_color(ring))
        .child(
            line()
                .child(marks::run_icon(state, cx))
                .child(
                    one_line(SharedString::from(format!("sidebar-run-title-{id}")), title)
                        .flex_1()
                        .text_sm()
                        .font_medium(),
                )
                .children(pinned.map(|_| edits::pin(cx)))
                .children(
                    text.ago(&run.updated_at)
                        .map(|ago| div().flex_none().text_xs().text_color(muted).child(ago)),
                ),
        )
        .child(
            line()
                .pl(px(ICON + GAP))
                .text_xs()
                .child(
                    div()
                        .flex_none()
                        .text_color(marks::run_color(state, cx))
                        .child(word),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(steps),
                )
                .children(toggle),
        )
        .on_click(menus::press(&open))
        .context_menu(move |menu, window, cx| menus::of_run(menu, &app, &of, &open, window, cx))
        .into_any_element()
}

/// A thread that a step works in: the step's name and how far the thread is.
fn thread_row<H: Host>(row: &StepThread<'_>, shown: &Shown<'_>, cx: &mut Context<H>) -> AnyElement {
    let id = &row.thread.id;
    let workflow = row.thread.workflow_run.as_ref();
    let workflow = workflow.map_or("", |origin| origin.workflow.as_str());
    let step = names(workflow, cx).step(row.step).into_owned();
    let word = (t(cx).step_state)(row.state);
    // The run that covers it is picked in its place.
    let picked = shown.open_run.is_none() && shown.open_thread == Some(id);
    let ring = cx.theme().ring;
    let selector = format!("sidebar-step-{id}");
    let presses = menus::presses(row, cx);
    let (app, name) = (shown.app.clone(), step.clone());
    let thread = WorkflowThread {
        thread_id: id.clone(),
        environment_id: None,
    };
    let element = h_flex()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .role(Role::ListItem)
        .aria_label(format!("{step}. {word}"))
        .aria_selected(picked)
        .tab_index(0)
        .w_full()
        .h(px(28.))
        .px(px(GAP - 1.))
        .gap(px(GAP))
        .cursor_pointer();
    look::picked(element, picked, cx)
        .focus_visible(move |style| style.border_color(ring))
        .child(marks::step_icon(row.state, cx))
        .child(
            one_line(SharedString::from(format!("sidebar-step-name-{id}")), step)
                .flex_1()
                .text_sm(),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(marks::step_color(row.state, cx))
                .child(word),
        )
        .on_click(menus::press(&presses[0]))
        .context_menu(move |menu, window, cx| {
            menus::of_thread(menu, &app, &thread, &name, &presses, window, cx)
        })
        .into_any_element()
}

#[cfg(test)]
mod tests;

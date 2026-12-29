//! The schedules that start the server's workflows by themselves: when each
//! starts its next run, what came of the times before, and the way to make,
//! change and delete one.
//!
//! The list and the open schedule stand side by side, or in each other's place
//! without room for both, as the runs do. Which one is open is the page's to
//! know: the list has all there is to say of each.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::Value;
use tern_core::timestamps;
use tern_protocol::ids::{WorkflowRunId, WorkflowTriggerId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowSkipReason, WorkflowSkippedOccurrence, WorkflowStartKind, WorkflowTrigger,
};
use tern_scheduled::schedule;
use tern_scheduled::workflows::Command;
use tern_scheduled::workflows::state::Workflows;
use tern_scheduled::workflows::state::library::Entry;
use tern_scheduled::workflows::state::schedules::ScheduleState;
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;
use tern_ui::surfaces;

use super::launcher::{self, Purpose};
use super::menus::{self, Press, only_on};
use super::question::failure_card;
use super::rows::{Move, Place, Rows};
use super::run::{column, fact, facts, note, section};
use super::stops::Stops;
use super::{
    Go, Host, Leave, NARROW, ShownServer, library, list, marks, names, on_this_server, open_pane,
    side_by_side, workflow_title,
};
use crate::{host, pickers};
use text::t;

pub(super) mod text;

/// How often the times to come are drawn again.
const TICK: Duration = Duration::from_secs(60);

/// The schedules in the page, under its header.
pub(super) struct SchedulesPane {
    app: Rc<dyn Host>,
    /// The page's, where the keys go when a row goes that had them.
    focus: FocusHandle,
    rows: Rows<WorkflowTriggerId>,
    open: Option<WorkflowTriggerId>,
    /// The open schedule's buttons.
    stops: Rc<Stops>,
    scroll: ScrollHandle,
    /// Draws the pane again as the next times come closer.
    clock: Option<Task<()>>,
    /// Where the pane is drawn. Empty before the first frame.
    bounds: Bounds<Pixels>,
    /// Where the open schedule is drawn, below the way back to the list.
    view: Bounds<Pixels>,
}

/// Whether the schedule `id` can be changed now.
pub(super) fn is_ready(workflows: &Workflows, id: &WorkflowTriggerId) -> bool {
    let sent = workflows.command_on_schedule(id);
    workflows.can_schedule() && sent.is_none_or(|sent| sent.failure().is_some())
}

/// Whether there is a form for `trigger`. It has no fields for what on GitHub
/// starts its runs yet.
pub(super) fn can_edit(trigger: &WorkflowTrigger) -> bool {
    trigger.github.is_none()
}

/// Opens the form that changes `trigger`, which then opens from `pane`.
pub(super) fn edit<P: EventEmitter<Go>>(
    app: Rc<dyn Host>,
    trigger: WorkflowTrigger,
    pane: WeakEntity<P>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workflows) = app.workflows(cx) else {
        return;
    };
    let workflow = trigger.workflow.clone();
    let title = workflow_title(workflows, &workflow, cx).to_owned();
    let purpose = Purpose::Edit(Box::new(trigger));
    launcher::open(app, workflow, title.into(), purpose, pane, window, cx);
}

/// Asks before `trigger` is deleted.
pub(super) fn confirm_delete(
    app: Rc<dyn Host>,
    trigger: &WorkflowTrigger,
    window: &mut Window,
    cx: &mut App,
) {
    let (id, name) = (trigger.trigger_id.clone(), trigger.title.clone());
    let delete = on_this_server(app, move |app, cx| app.delete_schedule(&id, cx), cx);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let delete = delete.clone();
        surfaces::alert(alert, cx)
            .title((text.delete_title)(&name))
            .description(text.delete_about)
            .ok_text(text.delete)
            .cancel_text(text.keep)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                delete(cx);
                true
            })
    });
}

impl EventEmitter<Go> for SchedulesPane {}

impl SchedulesPane {
    pub(super) fn new(app: Rc<dyn Host>, focus: FocusHandle, cx: &Context<Self>) -> Self {
        Self {
            app,
            focus,
            rows: Rows::default(),
            open: None,
            stops: Stops::new(cx.entity_id()),
            scroll: ScrollHandle::new(),
            clock: None,
            bounds: Bounds::default(),
            view: Bounds::default(),
        }
    }

    /// Opens a schedule, or leaves the one that is open.
    pub(super) fn open(&mut self, trigger: Option<WorkflowTriggerId>, cx: &mut Context<Self>) {
        if self.open != trigger {
            self.open = trigger;
            self.scroll.set_offset(Point::default());
        }
        cx.notify();
    }

    fn is_narrow(&self) -> bool {
        !self.bounds.is_empty() && self.bounds.size.width < px(NARROW)
    }

    /// Whether going back leads from the open schedule to the list, which it
    /// took the place of.
    pub(super) fn covers_list(&self, cx: &App) -> bool {
        let workflows = self.app.workflows(cx);
        self.is_narrow() && workflows.is_some_and(|workflows| self.opened(workflows).is_some())
    }

    /// The schedule that is open, unless it was deleted since.
    pub(super) fn opened<'a>(&self, workflows: &'a Workflows) -> Option<&'a WorkflowTrigger> {
        workflows.trigger(self.open.as_ref()?)
    }

    /// Up, down, Home and End move among the rows of the list. With focus on a
    /// button of the open schedule, or without the list, they scroll it instead.
    pub(super) fn key_down(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = Move::of(key) else { return };
        if self.stops.focused(window, cx).is_some() || self.covers_list(cx) {
            to.scroll(&self.scroll);
        } else {
            self.rows.go(to, self.open.as_ref(), window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn render_panes(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.bounds = room;
        let app = self.app.clone();
        let Some(workflows) = app.workflows(cx) else {
            return div();
        };
        let Some(schedules) = workflows.schedules() else {
            return div();
        };
        let text = t(cx);
        let again = || {
            let ask = |app: &dyn Host, cx: &mut App| app.follow_schedules(cx);
            list::try_again("workflow-schedules-reload", &self.app, ask, cx)
        };
        let standing = schedules.standing();
        if schedules.held().is_none() {
            let missing = text
                .list
                .missing(standing, Lucide::CalendarClock, again(), cx);
            return div().size_full().child(missing);
        }
        let notice = match schedules.is_stale() {
            true => Some(text.list.outdated(standing, again(), cx)),
            false => (!app.is_on(cx) && !workflows.triggers().is_empty())
                .then(|| list::off(text.off, &app, cx)),
        };
        let content = if workflows.triggers().is_empty() {
            look::empty_state(
                Lucide::CalendarClock,
                text.none,
                Some(text.none_hint.into()),
                cx,
            )
            .debug_selector(|| "workflow-no-schedules".into())
            .child(self.new_button(workflows, cx).pt_2())
        } else {
            let narrow = self.is_narrow();
            let covered = narrow && self.opened(workflows).is_some();
            let list = (!covered).then(|| self.render_list(workflows, narrow, window, cx));
            let open = self.opened(workflows).map(|_| {
                let back = narrow.then(|| {
                    let (pane, focus) = (cx.weak_entity(), self.focus.clone());
                    let leave: Leave = Box::new(move |window, cx| {
                        focus.focus(window, cx);
                        let _ = pane.update(cx, |pane, cx| pane.open(None, cx));
                    });
                    ("workflow-schedules-back", text.back, leave)
                });
                open_pane(in_room(cx.processor(Self::render_open)), back, cx)
            });
            let pick = (Lucide::CalendarClock, text.pick);
            side_by_side(list, open, pick, narrow, cx)
        };
        v_flex().size_full().children(notice).child(content)
    }

    /// The button that makes a schedule, for one of the workflows that can start
    /// on one.
    fn new_button(&self, workflows: &Workflows, cx: &Context<Self>) -> Div {
        let entries = workflows.entries().into_iter();
        let startable = entries
            .filter(|entry| workflows.can_start(entry.workflow(), WorkflowStartKind::Schedule));
        let workflow = |entry: Entry| {
            let title = SharedString::from(library::title(&entry, cx));
            (entry.workflow().to_owned(), title)
        };
        let startable: Vec<_> = startable.map(workflow).collect();
        let server = ShownServer::now(&self.app, cx);
        let (app, pane) = (self.app.clone(), cx.weak_entity());
        let button = Button::new("workflow-new-schedule")
            .debug_selector(|| "workflow-new-schedule".into())
            .outline()
            .small()
            .icon(IconName::Plus)
            .label(t(cx).new)
            .dropdown_caret(true)
            .disabled(startable.is_empty() || !workflows.can_schedule())
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                startable.iter().fold(menu, |menu, (workflow, title)| {
                    let (app, pane) = (app.clone(), pane.clone());
                    let (workflow, name) = (workflow.clone(), title.clone());
                    let item = PopupMenuItem::new(title.clone());
                    menu.item(item.on_click(only_on(&server, move |_, window, cx| {
                        let (app, pane) = (app.clone(), pane.clone());
                        let (workflow, name) = (workflow.clone(), name.clone());
                        launcher::open(app, workflow, name, Purpose::Schedule, pane, window, cx);
                    })))
                })
            });
        h_flex().child(button)
    }

    fn render_list(
        &mut self,
        workflows: &Workflows,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let triggers = workflows.triggers();
        let keys = triggers.iter().map(|trigger| trigger.trigger_id.clone());
        // The button to make one is the first child.
        let place = Place::At((1..=triggers.len()).collect());
        let focuses = self
            .rows
            .draw(keys.collect(), place, self.open.as_ref(), window, cx);
        let rows = triggers.iter().zip(focuses);
        let rows: Vec<AnyElement> = rows
            .map(|(trigger, focus)| self.render_row(workflows, trigger, focus, narrow, cx))
            .collect();
        div()
            .id("workflow-schedules")
            .debug_selector(|| "workflow-schedules".into())
            .role(Role::List)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.rows.scroll)
            .p_2()
            .child(self.new_button(workflows, cx).pb_2())
            .children(rows)
            .into_any_element()
    }

    /// A schedule: its name and when it starts its next run, where it stands and
    /// how often it starts one, and the workflow it starts.
    fn render_row(
        &self,
        workflows: &Workflows,
        trigger: &WorkflowTrigger,
        focus: FocusHandle,
        narrow: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let picked = self.open.as_ref() == Some(&trigger.trigger_id);
        let state = ScheduleState::of(trigger);
        let word = (text.state)(state);
        let often = describe(workflows, trigger, cx);
        let next = until_next(trigger, cx);
        let title = trigger.title.clone();
        let label = [
            Some(title.clone()),
            Some(word.into()),
            Some(often.clone()),
            next.clone(),
        ];
        let label: Vec<String> = label.into_iter().flatten().collect();
        let selector = format!("workflow-schedule-{}", trigger.trigger_id);
        let row = v_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(label.join(". "))
            .aria_selected(picked)
            .w_full()
            .px(px(7.))
            .py(px(7.))
            .mb_0p5()
            .gap_1()
            .cursor_pointer();
        let ring = theme.ring;
        let quiet = |words: String| {
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(words)
        };
        let workflow = workflow_title(workflows, &trigger.workflow, cx);
        // A schedule goes by the same name unless it was given its own.
        let workflow = (workflow != trigger.title).then(|| {
            h_flex()
                .pl(px(list::INDENT))
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Workflow).size_3().flex_none())
                .child(quiet(workflow.to_owned()))
        });
        let id = trigger.trigger_id.clone();
        let open: Press = {
            let id = id.clone();
            Rc::new(cx.listener(move |pane, _, window, cx| {
                if narrow {
                    // The schedule takes the list's place.
                    pane.focus.focus(window, cx);
                }
                pane.open(Some(id.clone()), cx);
            }))
        };
        let (app, pane) = (self.app.clone(), cx.weak_entity());
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .gap_2()
                    .child(marks::schedule_icon(state, cx))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
                    .children(next.map(|next| quiet(next).flex_none().text_xs())),
            )
            .child(
                h_flex()
                    .pl(px(list::INDENT))
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .text_color(marks::schedule_color(state, cx))
                            .child(word),
                    )
                    .child(quiet(often).flex_1()),
            )
            .children(workflow)
            .on_click(menus::press(&open))
            .context_menu(move |menu, _, cx| menus::of_schedule(menu, &app, &id, &open, &pane, cx))
            .into_any_element()
    }

    /// What there is of the open schedule, in the `room` it has.
    fn render_open(
        &mut self,
        room: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.view = room;
        let app = self.app.clone();
        let workflows = app.workflows(cx);
        let trigger = workflows.and_then(|workflows| Some((workflows, self.opened(workflows)?)));
        let parts = trigger.map(|(workflows, trigger)| {
            let mut parts = vec![self.render_heading(workflows, trigger, cx)];
            parts.extend(self.render_notes(workflows, trigger, cx));
            parts.push(self.render_facts(workflows, trigger, cx));
            parts.push(self.render_skipped(trigger, cx));
            parts.push(render_input(trigger, cx));
            parts.into_iter().map(column).collect::<Vec<_>>()
        });
        div()
            .id("workflow-schedule")
            .debug_selector(|| "workflow-schedule".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_6()
            .pt_4()
            .pb_6()
            .children(parts.into_iter().flatten())
    }

    /// What the schedule is called and where it stands, with its switch and what
    /// there is to do with it.
    fn render_heading(
        &self,
        workflows: &Workflows,
        trigger: &WorkflowTrigger,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let state = ScheduleState::of(trigger);
        let ready = is_ready(workflows, &trigger.trigger_id);
        let (app, id) = (self.app.clone(), trigger.trigger_id.clone());
        let switch = Switch::new("workflow-schedule-switch")
            .checked(trigger.enabled)
            .disabled(!ready)
            .on_change(move |on: &bool, _, cx| app.switch_schedule(&id, *on, cx));
        let switch = self.stops.group("workflow-schedule-switch", switch, cx);
        let (app, pane, edited) = (self.app.clone(), cx.weak_entity(), trigger.clone());
        let edit = Button::new("workflow-schedule-edit")
            .outline()
            .small()
            .label(text.edit)
            .disabled(!ready)
            .on_click(move |_, window, cx| {
                edit(app.clone(), edited.clone(), pane.clone(), window, cx)
            });
        let sent = workflows.command_on_schedule(&trigger.trigger_id);
        let deleting = sent.is_some_and(|sent| {
            sent.failure().is_none() && matches!(sent.command(), Command::DeleteTrigger(_))
        });
        let (app, deleted) = (self.app.clone(), trigger.clone());
        let delete = Button::new("workflow-schedule-delete")
            .outline()
            .small()
            .label(text.delete)
            .loading(deleting)
            .disabled(!ready)
            .on_click(move |_, window, cx| confirm_delete(app.clone(), &deleted, window, cx));
        let edit = can_edit(trigger).then_some(edit);
        let buttons = h_flex()
            .flex_none()
            .gap_2()
            .children(edit.map(|edit| self.stops.button("workflow-schedule-edit", edit, cx)))
            .child(self.stops.button("workflow-schedule-delete", delete, cx));
        let word = div()
            .text_color(marks::schedule_color(state, cx))
            .child((text.state)(state));
        v_flex()
            .gap_2()
            .pb_4()
            .child(
                // The buttons go below the title without room for both.
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_x_3()
                    .gap_y_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .text_lg()
                            .font_semibold()
                            .child(trigger.title.clone()),
                    )
                    .child(buttons),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(switch)
                    .child(marks::schedule_icon(state, cx))
                    .child(word),
            )
    }

    /// What keeps the schedule from starting what it should, and what became of
    /// the last change.
    fn render_notes(&self, workflows: &Workflows, trigger: &WorkflowTrigger, cx: &App) -> Vec<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let retired = trigger.retired.then(|| {
            let line = match workflows.offered(&trigger.workflow) {
                Some(_) => (text.retired)(trigger.version),
                None => text.gone.to_owned(),
            };
            note(theme.warning, line)
        });
        let newer = workflows.newer_version(trigger);
        let newer = newer.filter(|_| !trigger.retired).map(|version| {
            let line = (text.newer)(trigger.version, version);
            note(theme.muted_foreground, line)
        });
        let sent = workflows.command_on_schedule(&trigger.trigger_id);
        let failed = sent.and_then(|sent| failure_card(&self.app, &self.stops, 0, sent, None, cx));
        let notes = [retired, newer, failed.map(|card| div().child(card))];
        let notes = notes.into_iter().flatten();
        notes.map(|note| div().pb_3().child(note)).collect()
    }

    fn render_facts(
        &self,
        workflows: &Workflows,
        trigger: &WorkflowTrigger,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let locale = tern_ui::text::locale(cx);
        let title = workflow_title(workflows, &trigger.workflow, cx).to_owned();
        let known = workflows.entry(&trigger.workflow).is_some();
        let workflow = h_flex()
            .flex_wrap()
            .gap_x_2()
            .child((text.version)(&title, trigger.version))
            .children(known.then(|| {
                let go = Go::Workflow(trigger.workflow.clone());
                self.link("workflow-schedule-workflow", text.show_workflow, go, cx)
            }));
        let last = trigger.last_run.as_ref();
        let last = last.map(|run| {
            let due = timestamps::day_aware_now(&run.due_at, locale).unwrap_or_default();
            h_flex()
                .flex_wrap()
                .gap_x_2()
                .child(due)
                .child(self.run_link(
                    "workflow-schedule-last-run".into(),
                    &run.run_id,
                    text.show_run,
                    cx,
                ))
        });
        let last = last.unwrap_or_else(|| div().child(text.never_run));
        let next = trigger.next_at.as_deref().filter(|_| !trigger.retired);
        let next = next.map(|at| match until_next(trigger, cx) {
            Some(until) => {
                let at = timestamps::upcoming_now(at, locale).unwrap_or_default();
                format!("{at} ({until})")
            }
            None => text.due.to_owned(),
        });
        let next = next.unwrap_or_else(|| text.no_next.to_owned());
        let project = trigger.subject.as_ref();
        let project = project.map(|subject| subject.title.clone());
        facts(
            [(text.schedule, Some(describe(workflows, trigger, cx)))],
            cx,
        )
        .child(fact(text.next, div().child(next), cx))
        .child(fact(text.last, last, cx))
        .child(fact(text.workflow, workflow, cx))
        .children(project.map(|project| fact(text.project, div().child(project), cx)))
    }

    /// A small button that leads elsewhere in the page.
    fn link(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        go: Go,
        cx: &Context<Self>,
    ) -> Div {
        let id = id.into();
        let button = Button::new(id.clone())
            .outline()
            .xsmall()
            .label(label)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(go.clone())));
        self.stops.button(id, button, cx)
    }

    fn run_link(
        &self,
        id: SharedString,
        run: &WorkflowRunId,
        label: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        self.link(id, label, Go::Run(run.clone()), cx)
    }

    /// The times that started no run, the last one first, each with why.
    fn render_skipped(&self, trigger: &WorkflowTrigger, cx: &Context<Self>) -> Div {
        let text = t(cx);
        if trigger.skipped.is_empty() {
            return div();
        }
        let muted = cx.theme().muted_foreground;
        let locale = tern_ui::text::locale(cx);
        let rows = trigger.skipped.iter().enumerate();
        let rows = rows.map(|(index, skipped)| {
            let due = timestamps::day_aware_now(&skipped.due_at, locale).unwrap_or_default();
            let run = skipped.run_id.as_ref().map(|run| {
                let id = format!("workflow-skipped-run-{index}").into();
                h_flex()
                    .pt_1()
                    .child(self.run_link(id, run, text.show_earlier, cx))
            });
            v_flex()
                .child(div().font_medium().child(due))
                .child(div().text_color(muted).child(why(skipped, cx)))
                .children(run)
        });
        section(text.skipped, cx)
            .debug_selector(|| "workflow-skipped".into())
            .pt_4()
            .child(v_flex().gap_2().text_xs().children(rows))
    }
}

/// How often `trigger` starts a run, on the server's clock.
fn describe(workflows: &Workflows, trigger: &WorkflowTrigger, cx: &App) -> String {
    schedule::describe(
        &trigger.schedule,
        workflows.time_zone().as_ref(),
        &TimeZone::system(),
        Timestamp::now(),
        tern_ui::text::locale(cx),
    )
}

/// How far off the next run is. `None` for one that is due, and where none is
/// to come.
fn until_next(trigger: &WorkflowTrigger, cx: &App) -> Option<String> {
    let at = trigger.next_at.as_deref().filter(|_| !trigger.retired)?;
    let at = at.parse::<Timestamp>().ok()?;
    schedule::time_until(at, Timestamp::now(), tern_ui::text::locale(cx))
}

/// Why a time started no run, in the user's language where that always means the
/// same.
fn why(skipped: &WorkflowSkippedOccurrence, cx: &App) -> String {
    let text = t(cx);
    match skipped.reason {
        WorkflowSkipReason::Missed => text.missed.to_owned(),
        WorkflowSkipReason::Overlap => text.overlap.to_owned(),
        WorkflowSkipReason::Refused => (text.refused)(&skipped.detail),
        // The server says which issue it is about, or what GitHub answered.
        WorkflowSkipReason::Untrusted
        | WorkflowSkipReason::Unread
        | WorkflowSkipReason::Unknown => skipped.detail.clone(),
    }
}

/// What its runs start with, but for the project, which is said above.
fn render_input(trigger: &WorkflowTrigger, cx: &App) -> Div {
    let names = names(&trigger.workflow, cx);
    let muted = cx.theme().muted_foreground;
    let models = host::task_choices(cx).models;
    let subject = trigger.subject.as_ref().map(|subject| subject.key.as_str());
    let rows = trigger.input.iter().filter_map(|(input, value)| {
        let said = match value {
            Value::String(text) if Some(text.as_str()) == subject => return None,
            Value::String(text) => text.clone(),
            Value::Object(_) => pickers::agent_name(&models, &ModelSelection(value.clone()))?,
            _ => return None,
        };
        let name = names.input(input).to_owned();
        Some(
            v_flex()
                .child(div().child(name))
                .child(div().text_color(muted).child(said)),
        )
    });
    let rows: Vec<Div> = rows.collect();
    match rows.is_empty() {
        true => div(),
        false => section(t(cx).input, cx)
            .pt_4()
            .child(v_flex().gap_1p5().text_xs().children(rows)),
    }
}

impl Render for SchedulesPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stops.start_frame();
        self.stops.follow_focus(&self.scroll, self.view, window, cx);
        self.clock = Some(cx.spawn(async move |pane, cx| {
            cx.background_executor().timer(TICK).await;
            // The page can be gone by then.
            let _ = pane.update(cx, |_, cx| cx.notify());
        }));
        let panes = cx.processor(Self::render_panes);
        div().size_full().min_w_0().child(in_room(panes))
    }
}

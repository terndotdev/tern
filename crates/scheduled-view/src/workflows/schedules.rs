//! The schedules that start the server's workflows by themselves: when each
//! starts its next run, what came of the times before, and the way to make,
//! change and delete one.
//!
//! They are on a shelf of the page's list. Which one is open is the page's to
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
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;
use tern_ui::surfaces;

use super::launcher::{self, Purpose};
use super::menus::{self, Press, only_on};
use super::question::failure_card;
use super::rows::Move;
use super::run::{column, fact, facts, note, section};
use super::stops::Stops;
use super::{Go, Link, library, list, marks, names, on_this_server, workflow_title};
use crate::pickers;
use text::t;

pub(super) mod text;

/// How often the times to come are drawn again.
const TICK: Duration = Duration::from_secs(60);

/// The schedule that is open on the page.
pub(super) struct SchedulesPane {
    app: Rc<Link>,
    open: Option<WorkflowTriggerId>,
    /// The open schedule's buttons.
    stops: Rc<Stops>,
    scroll: ScrollHandle,
    /// Draws the pane again as the next times come closer.
    clock: Option<Task<()>>,
    /// Where the open schedule is drawn, below the way back to the list. Empty
    /// before the first frame.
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
    app: Rc<Link>,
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
    app: Rc<Link>,
    trigger: &WorkflowTrigger,
    window: &mut Window,
    cx: &mut App,
) {
    let (id, name) = (trigger.trigger_id.clone(), trigger.title.clone());
    let delete = on_this_server(app, move |app, cx| app.delete_schedule(&id, cx));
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

/// What there is to say over the schedules, or in their place: that they may
/// have changed since, that none starts while workflows are off, why they did
/// not come, or that there are none.
pub(super) fn notes(app: &Rc<Link>, workflows: &Workflows, cx: &App) -> Vec<AnyElement> {
    let Some(schedules) = workflows.schedules() else {
        return Vec::new();
    };
    let text = t(cx);
    let again = || {
        let ask = |app: &Link, cx: &mut App| app.follow_schedules(cx);
        list::try_again("workflow-schedules-reload", app, ask, cx)
    };
    if schedules.held().is_none() {
        let standing = schedules.standing();
        let missing = (text.list).missing(standing, Lucide::CalendarClock, again(), cx);
        return vec![div().w_full().py_4().child(missing).into_any_element()];
    }
    let none = workflows.triggers().is_empty();
    let over = match schedules.is_stale() {
        true => Some(text.list.outdated(schedules.standing(), again(), cx)),
        false => (!app.is_on(cx) && !none).then(|| list::off(text.off, app, cx)),
    };
    let empty = none.then(|| {
        list::quiet(text.none, cx)
            .debug_selector(|| "workflow-no-schedules".into())
            .child(div().pt_1().child(text.none_hint))
    });
    let notes = over.into_iter().chain(empty);
    notes.map(IntoElement::into_any_element).collect()
}

/// The button that makes a schedule, for one of the workflows that can start on
/// one.
pub(super) fn add_button(
    app: &Rc<Link>,
    workflows: &Workflows,
    pane: WeakEntity<SchedulesPane>,
    cx: &App,
) -> AnyElement {
    let entries = workflows.entries().into_iter();
    let startable =
        entries.filter(|entry| workflows.can_start(entry.workflow(), WorkflowStartKind::Schedule));
    let workflow = |entry: Entry| {
        let title = SharedString::from(library::title(&entry, cx));
        (entry.workflow().to_owned(), title)
    };
    let startable: Vec<_> = startable.map(workflow).collect();
    let server = app.clone();
    let app = app.clone();
    look::row_icon_button("workflow-new-schedule", IconName::Plus, t(cx).new)
        .debug_selector(|| "workflow-new-schedule".into())
        .disabled(startable.is_empty() || !workflows.can_schedule())
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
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
        })
        .into_any_element()
}

/// The line of a schedule: its name and when it starts its next run, or why it
/// starts none.
pub(super) fn row(
    app: &Rc<Link>,
    workflows: &Workflows,
    trigger: &WorkflowTrigger,
    (picked, focus): (bool, &FocusHandle),
    open: Press,
    pane: WeakEntity<SchedulesPane>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (ring, muted) = (theme.ring, theme.muted_foreground);
    let state = ScheduleState::of(trigger);
    let word = (t(cx).state)(state);
    let next = until_next(trigger, cx).filter(|_| state == ScheduleState::On);
    let title = trigger.title.clone();
    let workflow = workflow_title(workflows, &trigger.workflow, cx);
    // Whole here, as the row cuts them.
    let mut whole = vec![title.clone(), word.into(), describe(workflows, trigger, cx)];
    whole.extend(next.clone());
    // A schedule goes by the same name unless it was given its own.
    whole.extend((workflow != trigger.title).then(|| workflow.to_owned()));
    let end = match next {
        Some(next) => div().text_color(muted).child(next),
        None => div()
            .text_color(marks::schedule_color(state, cx))
            .child(word),
    };
    let selector = format!("workflow-schedule-{}", trigger.trigger_id);
    let row = h_flex()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .track_focus(focus)
        .role(Role::ListItem)
        .aria_label(whole.join(". "))
        .aria_selected(picked)
        .flex_none()
        .w_full()
        .min_h_8()
        .px(px(9.))
        .gap_2()
        .cursor_pointer();
    let (app, id) = (app.clone(), trigger.trigger_id.clone());
    look::picked(row, picked, cx)
        .focus_visible(move |style| style.border_color(ring))
        .child(marks::schedule_icon(state, cx))
        .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
        .child(end.flex_none().text_xs())
        .live_tooltip_element(move |_, _| {
            v_flex().gap_0p5().max_w(px(280.)).children(whole.clone())
        })
        .on_click(menus::press(&open))
        .context_menu(move |menu, _, cx| menus::of_schedule(menu, &app, &id, &open, &pane, cx))
        .into_any_element()
}

impl EventEmitter<Go> for SchedulesPane {}

impl SchedulesPane {
    pub(super) fn ask_by(&mut self, link: Rc<Link>) {
        self.app = link;
    }

    pub(super) fn new(app: Rc<Link>, cx: &Context<Self>) -> Self {
        Self {
            app,
            open: None,
            stops: Stops::new(cx.entity_id()),
            scroll: ScrollHandle::new(),
            clock: None,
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

    /// The schedule that is open, unless it was deleted since.
    pub(super) fn opened<'a>(&self, workflows: &'a Workflows) -> Option<&'a WorkflowTrigger> {
        workflows.trigger(self.open.as_ref()?)
    }

    /// Whether a button of the open schedule has the focus.
    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.stops.focused(window, cx).is_some()
    }

    /// Up, down, Home and End scroll the open schedule.
    pub(super) fn key_down(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(to) = Move::of(key) else { return };
        to.scroll(&self.scroll);
        cx.stop_propagation();
        cx.notify();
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
            parts.push(render_input(&app, trigger, cx));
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
fn render_input(app: &Link, trigger: &WorkflowTrigger, cx: &App) -> Div {
    let names = names(&trigger.workflow, cx);
    let muted = cx.theme().muted_foreground;
    let models = &app.choices(cx).models;
    let subject = trigger.subject.as_ref().map(|subject| subject.key.as_str());
    let rows = trigger.input.iter().filter_map(|(input, value)| {
        let said = match value {
            Value::String(text) if Some(text.as_str()) == subject => return None,
            Value::String(text) => text.clone(),
            Value::Object(_) => pickers::agent_name(models, &ModelSelection(value.clone()))?,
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
        let open = cx.processor(Self::render_open);
        div().size_full().min_w_0().child(in_room(open))
    }
}

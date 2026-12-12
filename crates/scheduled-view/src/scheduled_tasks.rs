//! The scheduled tasks section of the settings, and the form that creates
//! and edits a task.
//!
//! Ported from `ScheduledTasksSettings.tsx` in
//! `upstream/apps/web/src/components/settings`. The list shows each task's
//! schedule in plain words, its next and last run and an on or off switch;
//! the form is a centered dialog with a preview of the next runs.

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use tern_core::timestamps;
use tern_protocol::ids::{ProjectId, ScheduledTaskId};
use tern_protocol::scheduled_task::{
    RunStatus, Schedule, ScheduledTask, ScheduledTaskList, ScheduledTaskRef,
    SetScheduledTaskEnabled, UpsertScheduledTask,
};
use tern_protocol::shell::ModelSelection;
use tern_providers_interface::ModelChoice;
use tern_providers_interface::modes;
use tern_scheduled::schedule::{self as schedules, Draft, Kind, Preset, Unit};

use crate::host::{self, ScheduledState, ScheduledTasksShown, TaskChoices};
use crate::text::t;
use tern_scheduled::server::ScheduledTaskCall;
use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::text;

/// How many coming runs the form lists.
const PREVIEW_RUNS: usize = 3;

/// The zone the server runs fixed times in, when it said and tern knows it.
fn server_zone(list: &ScheduledTaskList) -> Option<TimeZone> {
    list.time_zone
        .as_deref()
        .and_then(|name| TimeZone::get(name).ok())
}

/// What the zone is called in a note: its name and abbreviation now.
fn zone_label(zone: &TimeZone, now: Timestamp) -> String {
    let short = schedules::zone_name(zone, now);
    match zone.iana_name() {
        Some(name) if name != short => format!("{name} ({short})"),
        Some(name) => name.to_owned(),
        None => short,
    }
}

/// The active server's tasks, as the settings page shows them.
pub struct ScheduledTasksView {
    /// Why the last change to a task failed.
    error: Option<SharedString>,
    /// Tasks with a change on its way, whose controls wait for it.
    busy: HashSet<ScheduledTaskId>,
    _shown: Subscription,
    /// Redraws the times until the next runs.
    _tick: Task<()>,
}

impl ScheduledTasksView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let shown = cx.observe_global::<ScheduledTasksShown>(|_, cx| cx.notify());
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            error: None,
            busy: HashSet::new(),
            _shown: shown,
            _tick: tick,
        }
    }

    /// Opens the form for a new task, or to edit `task`.
    pub fn open_form(
        &mut self,
        task: Option<ScheduledTask>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zone = match cx.try_global::<ScheduledTasksShown>() {
            Some(ScheduledTasksShown(Some(ScheduledState::Loaded(list)))) => server_zone(list),
            _ => None,
        };
        let form = cx.new(|cx| TaskForm::new(task, zone, window, cx));
        open_form_dialog(form, window, cx);
    }

    /// Sends `call` for `task`, and shows why it failed if it does.
    fn send(&mut self, task: ScheduledTaskId, call: ScheduledTaskCall, cx: &mut Context<Self>) {
        let Some(answer) = host::call_scheduled(call, cx) else {
            return;
        };
        self.error = None;
        self.busy.insert(task.clone());
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&task);
                if let Err(error) = result {
                    this.error = Some((t(cx).action_failed)(&error).into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_delete(
        &mut self,
        task: &ScheduledTask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, title) = (task.id.clone(), task.title.clone());
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (id, view, t) = (id.clone(), view.clone(), t(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_title)
                .description((t.delete_body)(&title))
                .ok_text(t.delete_button)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let call = ScheduledTaskCall::Delete(ScheduledTaskRef { id: id.clone() });
                    let id = id.clone();
                    // The settings page outlives its dialogs.
                    let _ = view.update(cx, |view, cx| view.send(id, call, cx));
                    true
                })
        });
    }

    fn render_task(
        &self,
        task: &ScheduledTask,
        zone: Option<&TimeZone>,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let st = t(cx);
        let locale = text::locale(cx);
        let local = TimeZone::system();
        let theme = cx.theme();
        let busy = self.busy.contains(&task.id);
        let words = schedules::describe(&task.schedule, zone, &local, now, locale);
        let state = task_state(task, now, cx);
        let (status, color) = match task.last_run_status {
            RunStatus::Succeeded => (Some(st.succeeded), theme.success),
            RunStatus::Failed => (Some(st.failed), theme.danger),
            RunStatus::Running => (Some(st.running), theme.info),
            RunStatus::Never | RunStatus::Unknown => (None, theme.muted_foreground),
        };
        let last = task
            .last_run_at
            .as_deref()
            .and_then(|at| timestamps::day_aware_now(at, locale))
            .map_or_else(|| st.never_run.to_owned(), |when| (st.last_run)(&when));
        let editable = matches!(
            task.schedule,
            Schedule::Interval { .. } | Schedule::FixedTime { .. } | Schedule::Once { .. }
        );
        let runnable = task.schedule != Schedule::Webhook;
        let latest = host::latest_run_thread(task, cx);
        let view = cx.weak_entity();
        let menu_task = task.clone();
        let menu = Button::new(SharedString::from(format!("task-menu-{}", task.id)))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(st.actions)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let st = t(cx);
                let item = |label: &'static str, icon: Icon| PopupMenuItem::new(label).icon(icon);
                let on = |action: fn(
                    &mut ScheduledTasksView,
                    &ScheduledTask,
                    &mut Window,
                    &mut Context<ScheduledTasksView>,
                )| {
                    let (view, task) = (view.clone(), menu_task.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        // The settings page outlives its menus.
                        let _ = view.update(cx, |view, cx| action(view, &task, window, cx));
                    }
                };
                let open = latest.clone();
                menu.item(
                    item(st.edit, Lucide::Pencil.into())
                        .disabled(!editable)
                        .on_click(on(|view, task, window, cx| {
                            view.open_form(Some(task.clone()), window, cx)
                        })),
                )
                .item(
                    item(st.run_now, IconName::Play.into())
                        .disabled(!runnable)
                        .on_click(on(|view, task, _, cx| {
                            let call = ScheduledTaskCall::RunNow(ScheduledTaskRef {
                                id: task.id.clone(),
                            });
                            view.send(task.id.clone(), call, cx)
                        })),
                )
                .item(
                    item(st.open_latest_run, IconName::ExternalLink.into())
                        .disabled(open.is_none())
                        .on_click(move |_, window, cx| {
                            if let Some(thread) = open.clone() {
                                host::open_thread(thread, window, cx);
                            }
                        }),
                )
                .separator()
                .item(item(st.delete, Lucide::Trash.into()).on_click(on(
                    |view, task, window, cx| view.confirm_delete(task, window, cx),
                )))
            });
        let switch_task = task.id.clone();
        let switch = Switch::new(SharedString::from(format!("task-enabled-{}", task.id)))
            .checked(task.enabled)
            .disabled(busy)
            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                let call = ScheduledTaskCall::SetEnabled(SetScheduledTaskEnabled {
                    id: switch_task.clone(),
                    enabled: *on,
                });
                this.send(switch_task.clone(), call, cx);
            }));
        let edit_task = task.clone();
        h_flex()
            .id(SharedString::from(format!("task-{}", task.id)))
            .w_full()
            .min_h(px(64.))
            .gap_6()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .when(editable, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_form(Some(edit_task.clone()), window, cx)
                    }))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(task.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("{words}, {state}")),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .children(status.map(|status| {
                                h_flex()
                                    .gap_1()
                                    .text_color(color)
                                    .child(div().size_1p5().rounded_full().bg(color))
                                    .child(status)
                            }))
                            .child(div().flex_none().child(last))
                            .children(task.last_run_error.clone().map(|error| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.danger)
                                    .child(error)
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    // A click on a control is not a click on the row.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(switch)
                    .child(menu),
            )
            .into_any_element()
    }
}

impl Render for ScheduledTasksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = t(cx);
        let theme = cx.theme();
        let state = cx
            .try_global::<ScheduledTasksShown>()
            .and_then(|shown| shown.0.clone());
        let connected = host::task_choices(cx).connected;
        let now = Timestamp::now();
        let new_task = Button::new("new-scheduled-task")
            .primary()
            .small()
            .icon(IconName::Plus)
            .label(st.new_task)
            .disabled(!connected || !matches!(state, Some(ScheduledState::Loaded(_))))
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)));
        let zone = match &state {
            Some(ScheduledState::Loaded(list)) => server_zone(list),
            _ => None,
        };
        let header = h_flex()
            .w_full()
            .gap_4()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(
                        zone.as_ref()
                            .map(|zone| (st.zone_note)(&zone_label(zone, now))),
                    ),
            )
            .child(new_task);
        let error = self.error.clone().map(|error| {
            div()
                .w_full()
                .py_2()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
        });
        let placeholder = |element: Div| div().w_full().h(px(240.)).child(element);
        let body: AnyElement = match &state {
            None => placeholder(look::empty_state(
                Lucide::CalendarClock,
                st.disconnected,
                None,
                cx,
            ))
            .into_any_element(),
            Some(ScheduledState::Loading) => task_rows_skeleton(st.loading, cx).into_any_element(),
            Some(ScheduledState::Unavailable) => placeholder(look::empty_state(
                Lucide::CalendarClock,
                st.unavailable,
                None,
                cx,
            ))
            .into_any_element(),
            Some(ScheduledState::Loaded(list)) if list.tasks.is_empty() => {
                placeholder(look::empty_state(
                    Lucide::CalendarClock,
                    st.none,
                    Some(st.none_hint.into()),
                    cx,
                ))
                .into_any_element()
            }
            Some(ScheduledState::Loaded(list)) => {
                let rows: Vec<AnyElement> = schedules::sorted(&list.tasks)
                    .into_iter()
                    .map(|task| self.render_task(task, zone.as_ref(), now, cx))
                    .collect();
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .children(rows)
                    .into_any_element()
            }
        };
        v_flex().w_full().child(header).children(error).child(body)
    }
}

fn task_rows_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    let border = cx.theme().border;
    v_flex()
        .id("scheduled-tasks-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .border_t_1()
        .border_color(border)
        .children((0..2).map(|_| {
            h_flex()
                .w_full()
                .min_h(px(64.))
                .gap_6()
                .py_2p5()
                .border_b_1()
                .border_color(border)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(look::skeleton(Pill, cx).w(rems(10.)).max_w_full().h_3p5())
                        .child(look::skeleton(Pill, cx).w_full().max_w(px(384.)).h_2p5())
                        .child(look::skeleton(Pill, cx).w(rems(12.)).max_w_full().h_2p5()),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .child(look::skeleton(Pill, cx).w_9().h_5())
                        .child(look::skeleton(Line, cx).size_6()),
                )
        }))
}

/// Where a task's runs work.
#[derive(Debug, Clone, PartialEq)]
enum Place {
    /// A worktree made for each run.
    NewWorktree,
    ProjectFolder,
    /// The task's own, from a server or an agent, kept as it was.
    Kept(Value),
}

/// The form for a task: what it runs, where, with which model, and when.
pub struct TaskForm {
    /// The task being edited, `None` for a new one.
    editing: Option<ScheduledTask>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    time: Entity<InputState>,
    every: Entity<InputState>,
    date: Entity<InputState>,
    date_time: Entity<InputState>,
    project: Option<ProjectId>,
    /// The model the user chose. A new task takes its project's.
    model: Option<ModelSelection>,
    runtime_mode: String,
    interaction_mode: String,
    place: Place,
    /// The project's default branch, which a new worktree starts from, and
    /// whether its folder is a repository, once listed.
    refs: Option<(ProjectId, Option<String>, bool)>,
    draft: Draft,
    /// The server's zone for fixed times.
    zone: Option<TimeZone>,
    enabled: bool,
    error: Option<SharedString>,
    saving: bool,
    _typing: Vec<Subscription>,
    _refs: Option<Task<()>>,
}

impl TaskForm {
    fn new(
        task: Option<ScheduledTask>,
        zone: Option<TimeZone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let st = t(cx);
        let local = TimeZone::system();
        let now = Timestamp::now();
        let mut draft = task.as_ref().map_or_else(
            || Draft::new(now, &local),
            |task| Draft::from_schedule(&task.schedule, &local),
        );
        draft.set_once_default(now, &local);
        let field =
            |value: &str, placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
                let (value, placeholder) = (value.to_owned(), placeholder.to_owned());
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                })
            };
        let name = field(
            task.as_ref().map_or("", |task| task.title.as_str()),
            st.name_placeholder,
            window,
            cx,
        );
        let prompt_text = task
            .as_ref()
            .map_or(String::new(), |task| task.prompt.clone());
        let prompt = cx.new(|cx| {
            let mut prompt = TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(st.prompt_placeholder);
            prompt.set_value(prompt_text, window, cx);
            prompt
        });
        let time = field(&draft.time, "09:00", window, cx);
        let every = field(&draft.every, "15", window, cx);
        let date = field(&draft.date, "2026-12-03", window, cx);
        let date_time = field(&draft.date_time, "14:00", window, cx);
        let mut typing = Vec::new();
        for input in [&name, &time, &every, &date, &date_time] {
            typing.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.sync(cx);
                }
            }));
        }
        typing.push(cx.subscribe(&prompt, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.error = None;
                cx.notify();
            }
        }));
        let choices = host::task_choices(cx);
        let project = task
            .as_ref()
            .map(|task| task.project_id.clone())
            .or_else(|| choices.projects.first().map(|project| project.id.clone()));
        let place = match &task {
            None => Place::NewWorktree,
            Some(task) => match task.workspace_strategy.get("type").and_then(Value::as_str) {
                Some("worktree") => Place::NewWorktree,
                Some("root") => Place::ProjectFolder,
                _ => Place::Kept(task.workspace_strategy.clone()),
            },
        };
        let mut form = Self {
            model: task.as_ref().map(|task| task.model_selection.clone()),
            runtime_mode: task.as_ref().map_or_else(
                || "full-access".to_owned(),
                |task| task.runtime_mode.clone(),
            ),
            interaction_mode: task.as_ref().map_or_else(
                || modes::DEFAULT_INTERACTION_MODE.to_owned(),
                |task| task.interaction_mode.clone(),
            ),
            enabled: task.as_ref().is_none_or(|task| task.enabled),
            editing: task,
            name,
            prompt,
            time,
            every,
            date,
            date_time,
            project: None,
            place,
            refs: None,
            draft,
            zone,
            error: None,
            saving: false,
            _typing: typing,
            _refs: None,
        };
        form.set_project(project, cx);
        form
    }

    /// Reads the schedule's fields into the draft.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let value = |input: &Entity<InputState>, cx: &App| input.read(cx).value().to_string();
        self.draft.time = value(&self.time, cx);
        self.draft.every = value(&self.every, cx);
        self.draft.date = value(&self.date, cx);
        self.draft.date_time = value(&self.date_time, cx);
        self.error = None;
        cx.notify();
    }

    /// Moves the task to `project`, and finds the branch its worktrees
    /// start from.
    fn set_project(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        self.project = project.clone();
        self.error = None;
        let Some(project) = project else {
            return;
        };
        let choices = host::task_choices(cx);
        let Some(root) = choices
            .projects
            .iter()
            .find(|candidate| candidate.id == project)
            .map(|project| project.root.clone())
        else {
            return;
        };
        let Some(answer) = host::find_base(root, cx) else {
            return;
        };
        self._refs = Some(cx.spawn(async move |this, cx| {
            let (base, is_repo) = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.refs = Some((project, base, is_repo));
                cx.notify();
            });
        }));
    }

    /// The model the task runs with: the one chosen, else the project's.
    fn model(&self, cx: &App) -> Option<ModelSelection> {
        self.model.clone().or_else(|| {
            self.project
                .as_ref()
                .and_then(|project| host::default_task_model(project, cx))
        })
    }

    fn model_choice<'a>(&self, choices: &'a TaskChoices, cx: &App) -> Option<&'a ModelChoice> {
        let model = self.model(cx)?;
        choices.models.iter().find(|choice| choice.is(&model))
    }

    /// Where the runs work, as the save sends it. `None` while the
    /// project's branches are not listed yet.
    fn workspace_strategy(&self) -> Option<Value> {
        match &self.place {
            Place::Kept(strategy) => Some(strategy.clone()),
            Place::ProjectFolder => Some(json!({ "type": "root" })),
            Place::NewWorktree => {
                // An edit that keeps a worktree keeps its base.
                if let Some(task) = &self.editing
                    && task.project_id == *self.project.as_ref()?
                    && task.workspace_strategy.get("type").and_then(Value::as_str)
                        == Some("worktree")
                {
                    return Some(task.workspace_strategy.clone());
                }
                let (project, base, is_repo) = self.refs.as_ref()?;
                if project != self.project.as_ref()? {
                    return None;
                }
                if !is_repo {
                    return Some(json!({ "type": "root" }));
                }
                Some(json!({
                    "type": "worktree",
                    "baseRef": base.clone().unwrap_or_else(|| "main".to_owned()),
                    "startFromOrigin": true,
                }))
            }
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let st = t(cx);
        let locale = text::locale(cx);
        let title = self.name.read(cx).value().trim().to_owned();
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let model = self.model(cx);
        let (Some(project), Some(model), false, false) = (
            self.project.clone(),
            model,
            title.is_empty(),
            prompt.is_empty(),
        ) else {
            self.error = Some(st.incomplete.into());
            cx.notify();
            return;
        };
        let schedule = match self.draft.schedule(Timestamp::now(), &TimeZone::system()) {
            Ok(schedule) => schedule,
            Err(error) => {
                self.error = Some(error.message(locale).into());
                cx.notify();
                return;
            }
        };
        let Some(workspace_strategy) = self.workspace_strategy() else {
            return;
        };
        let input = UpsertScheduledTask {
            id: self.editing.as_ref().map(|task| task.id.clone()),
            require_existing: self.editing.as_ref().map(|_| true),
            title,
            prompt,
            enabled: self.enabled,
            schedule,
            project_id: project,
            workspace_strategy,
            model_selection: model,
            runtime_mode: self.runtime_mode.clone(),
            interaction_mode: self.interaction_mode.clone(),
            creation_source: "web",
        };
        let Some(answer) = host::call_scheduled(ScheduledTaskCall::Upsert(Box::new(input)), cx)
        else {
            return;
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some((st.action_failed)(&error).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.draft.kind = kind;
        self.error = None;
        cx.notify();
    }

    fn apply_preset(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<Self>) {
        self.draft.apply(preset, &TimeZone::system());
        let (time, every) = (self.draft.time.clone(), self.draft.every.clone());
        self.time
            .update(cx, |input, cx| input.set_value(time, window, cx));
        self.every
            .update(cx, |input, cx| input.set_value(every, window, cx));
        self.error = None;
        cx.notify();
    }

    fn render_project(&self, choices: &TaskChoices, cx: &mut Context<Self>) -> AnyElement {
        let st = t(cx);
        let label = self
            .project
            .as_ref()
            .and_then(|id| choices.projects.iter().find(|project| &project.id == id))
            .map_or_else(
                || st.choose_project.to_owned(),
                |project| project.title.clone(),
            );
        let projects = choices.projects.clone();
        let current = self.project.clone();
        let form = cx.weak_entity();
        Button::new("task-project")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                projects.iter().fold(menu, |menu, project| {
                    let (form, id) = (form.clone(), project.id.clone());
                    menu.item(
                        PopupMenuItem::new(project.title.clone())
                            .checked(current.as_ref() == Some(&project.id))
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                // The dialog outlives its menus.
                                let _ = form.update(cx, |form, cx| form.set_project(Some(id), cx));
                            }),
                    )
                })
            })
            .into_any_element()
    }

    fn render_model(&self, choices: &TaskChoices, cx: &mut Context<Self>) -> AnyElement {
        let st = t(cx);
        let locale = text::locale(cx);
        let chosen = self.model_choice(choices, cx).cloned();
        let label = match (&chosen, self.model(cx)) {
            (Some(choice), _) => choice.name.clone(),
            // A saved model whose provider cannot run now still names it.
            (None, Some(model)) => model
                .0
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            (None, None) => st.no_model.to_owned(),
        };
        let models = choices.models.clone();
        let current = self.model(cx);
        let form = cx.weak_entity();
        let model = Button::new("task-model")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(models.is_empty())
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let mut provider = None;
                models.iter().fold(menu, |menu, choice| {
                    let menu = if provider.as_ref() != Some(&choice.provider) {
                        provider = Some(choice.provider.clone());
                        menu.label(choice.provider.clone())
                    } else {
                        menu
                    };
                    let (form, picked) = (form.clone(), choice.clone());
                    menu.item(
                        PopupMenuItem::new(choice.name.clone())
                            .checked(current.as_ref().is_some_and(|model| choice.is(model)))
                            .on_click(move |_, _, cx| {
                                let picked = picked.clone();
                                let _ = form.update(cx, |form, cx| {
                                    let current = form.model(cx);
                                    form.model =
                                        Some(host::task_model(&picked, current.as_ref(), cx));
                                    // A mode its provider lacks would fail each run.
                                    let supported =
                                        modes::runtime_modes(picked.runtime_modes.as_deref());
                                    if !supported.iter().any(|mode| mode.id == form.runtime_mode)
                                        && let Some(mode) = supported.last()
                                    {
                                        form.runtime_mode = mode.id.to_owned();
                                    }
                                    if !picked.plan_mode {
                                        form.interaction_mode =
                                            modes::DEFAULT_INTERACTION_MODE.to_owned();
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                })
            });
        let supported = modes::runtime_modes(
            chosen
                .as_ref()
                .and_then(|choice| choice.runtime_modes.as_deref()),
        );
        let runtime = self.runtime_mode.clone();
        let form = cx.weak_entity();
        let mode = Button::new("task-runtime-mode")
            .outline()
            .small()
            .icon(Lucide::Shield)
            .label(modes::runtime_mode_label(&self.runtime_mode, locale).to_owned())
            .dropdown_caret(true)
            .tooltip(st.permissions)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                supported.iter().fold(menu, |menu, mode| {
                    let (form, id) = (form.clone(), mode.id);
                    menu.item(
                        PopupMenuItem::new(mode.label(locale))
                            .checked(runtime == mode.id)
                            .on_click(move |_, _, cx| {
                                let _ = form.update(cx, |form, cx| {
                                    form.runtime_mode = id.to_owned();
                                    cx.notify();
                                });
                            }),
                    )
                })
            });
        let plan = chosen
            .as_ref()
            .is_some_and(|choice| choice.plan_mode)
            .then(|| {
                Switch::new("task-plan-mode")
                    .label(st.plan_mode)
                    .checked(self.interaction_mode == modes::PLAN_INTERACTION_MODE)
                    .on_change(cx.listener(|form, on: &bool, _, cx| {
                        form.interaction_mode = if *on {
                            modes::PLAN_INTERACTION_MODE
                        } else {
                            modes::DEFAULT_INTERACTION_MODE
                        }
                        .to_owned();
                        cx.notify();
                    }))
            });
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(model)
            .child(mode)
            .children(plan)
            .into_any_element()
    }

    fn render_place(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = t(cx);
        let theme = cx.theme();
        let mut options = vec![
            (Place::NewWorktree, st.new_worktree),
            (Place::ProjectFolder, st.project_folder),
        ];
        if let Place::Kept(strategy) = &self.place {
            options.push((Place::Kept(strategy.clone()), st.its_checkout));
        }
        let form = cx.weak_entity();
        let hint = match &self.place {
            Place::NewWorktree => self
                .workspace_strategy()
                .and_then(|strategy| strategy.get("baseRef")?.as_str().map(str::to_owned))
                .map(|base| (st.branches_from)(&base)),
            Place::Kept(strategy) => strategy
                .get("worktreePath")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Place::ProjectFolder => None,
        };
        v_flex()
            .gap_1()
            .child(segmented(
                "task-place",
                options,
                self.place.clone(),
                move |place, cx| {
                    let _ = form.update(cx, |form, cx| {
                        form.place = place;
                        cx.notify();
                    });
                },
                cx,
            ))
            .children(hint.map(|hint| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint)
            }))
            .into_any_element()
    }

    fn render_schedule(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = t(cx);
        let locale = text::locale(cx);
        let theme = cx.theme();
        let local = TimeZone::system();
        let now = Timestamp::now();
        let form = cx.weak_entity();
        let presets = h_flex()
            .flex_wrap()
            .gap_1p5()
            .children(Preset::ALL.map(|preset| {
                let form = form.clone();
                let words = schedules::describe(&preset.schedule(), None, &local, now, locale);
                Button::new(SharedString::from(format!("preset-{preset:?}")))
                    .outline()
                    .xsmall()
                    .label(words)
                    .on_click(move |_, window, cx| {
                        let _ = form.update(cx, |form, cx| form.apply_preset(preset, window, cx));
                    })
            }));
        let form = cx.weak_entity();
        let kinds = segmented(
            "task-kind",
            vec![
                (Kind::Fixed, st.kind_fixed),
                (Kind::Once, st.kind_once),
                (Kind::Interval, st.kind_interval),
            ],
            self.draft.kind,
            move |kind, cx| {
                let _ = form.update(cx, |form, cx| form.set_kind(kind, cx));
            },
            cx,
        );
        let field = |label: &'static str, control: AnyElement| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(control)
        };
        let small = |input: &Entity<InputState>, width: f32| {
            div()
                .w(px(width))
                .child(Input::new(input).small())
                .into_any_element()
        };
        let fields = match self.draft.kind {
            Kind::Fixed => {
                let form = cx.weak_entity();
                // Monday first, as a week reads.
                let days = h_flex()
                    .gap_1()
                    .children([1u8, 2, 3, 4, 5, 6, 0].map(|day| {
                        let on = self.draft.weekdays.contains(&day);
                        let form = form.clone();
                        div()
                            .id(("task-day", usize::from(day)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_7()
                            .rounded(theme.radius)
                            .border_1()
                            .text_xs()
                            .cursor_pointer()
                            .map(|this| {
                                if on {
                                    this.bg(theme.accent)
                                        .border_color(theme.ring.opacity(0.4))
                                        .font_medium()
                                        .text_color(theme.accent_foreground)
                                } else {
                                    this.border_color(theme.border)
                                        .text_color(theme.muted_foreground)
                                        .hover(|this| this.text_color(theme.foreground))
                                }
                            })
                            .on_click(move |_, _, cx| {
                                let _ = form.update(cx, |form, cx| {
                                    if !form.draft.weekdays.remove(&day) {
                                        form.draft.weekdays.insert(day);
                                    }
                                    form.error = None;
                                    cx.notify();
                                });
                            })
                            .child(schedules::weekday_name(day, locale))
                    }));
                v_flex()
                    .gap_2()
                    .child(field(st.time, small(&self.time, 96.)))
                    .child(field(st.days, days.into_any_element()))
            }
            Kind::Once => v_flex()
                .gap_2()
                .child(field(st.date, small(&self.date, 128.)))
                .child(field(st.time, small(&self.date_time, 96.))),
            Kind::Interval => {
                let form = cx.weak_entity();
                let units = segmented(
                    "task-unit",
                    vec![(Unit::Minutes, st.minutes), (Unit::Hours, st.hours)],
                    self.draft.unit,
                    move |unit, cx| {
                        let _ = form.update(cx, |form, cx| {
                            form.draft.unit = unit;
                            form.error = None;
                            cx.notify();
                        });
                    },
                    cx,
                );
                v_flex().child(field(
                    st.every,
                    h_flex()
                        .gap_2()
                        .child(small(&self.every, 72.))
                        .child(units)
                        .into_any_element(),
                ))
            }
        };
        // The preview: the schedule in words and its next runs, or why it
        // cannot be saved.
        let zone_for_runs = match self.draft.kind {
            Kind::Fixed => self.zone.clone().unwrap_or_else(|| local.clone()),
            _ => local.clone(),
        };
        let preview = match self.draft.schedule(now, &local) {
            Ok(schedule) => {
                let words = schedules::describe(&schedule, self.zone.as_ref(), &local, now, locale);
                let runs: Vec<String> =
                    schedules::next_runs(&schedule, &zone_for_runs, now, PREVIEW_RUNS)
                        .iter()
                        .map(|run| {
                            let run = run.timestamp().to_zoned_datetime(local.clone());
                            schedules::run_time(&run, now, locale)
                        })
                        .collect();
                let zone_note = match self.draft.kind {
                    Kind::Fixed => self
                        .zone
                        .as_ref()
                        .map(|zone| (st.server_zone)(&zone_label(zone, now))),
                    Kind::Once => Some((st.local_zone)(&zone_label(&local, now))),
                    Kind::Interval => None,
                };
                v_flex()
                    .gap_1()
                    .child(div().text_sm().font_medium().child(words))
                    .when(!runs.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(st.next_runs),
                        )
                        .children(runs.into_iter().map(|run| {
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .child(
                                    Icon::new(Lucide::CalendarClock)
                                        .size_3()
                                        .text_color(theme.muted_foreground),
                                )
                                .child(run)
                        }))
                    })
                    .children(zone_note.map(|note| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(note)
                    }))
            }
            Err(error) => v_flex().child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.message(locale)),
            ),
        };
        v_flex()
            .gap_3()
            .child(presets)
            .child(kinds)
            .child(fields)
            .child(
                div()
                    .px_3()
                    .py_2p5()
                    .rounded(px(look::RADIUS_LG))
                    .bg(look::code_surface(cx))
                    .border_1()
                    .border_color(theme.border)
                    .child(preview),
            )
            .into_any_element()
    }
}

impl Render for TaskForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = t(cx);
        let choices = host::task_choices(cx);
        let section = |label: &'static str, control: AnyElement| {
            v_flex()
                .gap_1p5()
                .child(div().text_xs().font_medium().child(label))
                .child(control)
        };
        let read_only = self
            .editing
            .as_ref()
            .is_some_and(|task| matches!(task.schedule, Schedule::Webhook | Schedule::Other));
        let project = self.render_project(&choices, cx);
        let place = self.render_place(cx);
        let model = self.render_model(&choices, cx);
        let schedule = self.render_schedule(cx);
        let theme = cx.theme();
        let enabled = h_flex()
            .gap_4()
            .child(
                v_flex()
                    .flex_1()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(st.enabled))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(st.enabled_help),
                    ),
            )
            .child(
                Switch::new("task-enabled")
                    .checked(self.enabled)
                    .on_change(cx.listener(|form, on: &bool, _, cx| {
                        form.enabled = *on;
                        cx.notify();
                    })),
            );
        // The dialog stays within the window; its fields scroll.
        let height = window.viewport_size().height * 0.7;
        v_flex()
            .id("task-form")
            .max_h(height)
            .overflow_y_scroll()
            // Room for a focused field's ring, which the scroll clips, with the
            // fields still lined up with the dialog's title.
            .m(px(-4.))
            .p_1()
            .gap_3()
            .when(read_only, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(st.webhook_read_only),
                )
            })
            .child(section(st.name, Input::new(&self.name).into_any_element()))
            .child(section(
                st.prompt,
                Textarea::new(&self.prompt).into_any_element(),
            ))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(section(st.project, project)))
                    .child(div().flex_none().child(section(st.workspace, place))),
            )
            .child(section(st.model, model))
            .child(section(st.schedule, schedule))
            .child(enabled)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_xs().text_color(theme.danger).child(error)),
            )
    }
}

/// Opens `form` as a centered dialog.
fn open_form_dialog(form: Entity<TaskForm>, window: &mut Window, cx: &mut App) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        let t = t(cx);
        let state = form.read(cx);
        let title = if state.editing.is_some() {
            t.edit_task_title
        } else {
            t.new_task_title
        };
        let confirm = if state.editing.is_some() {
            t.save
        } else {
            t.create
        };
        let read_only = state
            .editing
            .as_ref()
            .is_some_and(|task| matches!(task.schedule, Schedule::Webhook | Schedule::Other));
        let saving = state.saving;
        let save = form.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title)
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("save-task")
                            .primary()
                            .label(confirm)
                            .loading(saving)
                            .disabled(read_only || saving)
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.save(window, cx))
                            }),
                    ),
            )
    });
}

/// A segmented control of a few `options`, the chosen one filled, as the
/// settings draw one.
fn segmented<T: Clone + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, &'static str)>,
    current: T,
    choose: impl Fn(T, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    // Only as wide as its choices, wherever it sits.
    h_flex()
        .child(
            h_flex()
                .p_0p5()
                .gap_0p5()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.5))
                .children(
                    options
                        .into_iter()
                        .enumerate()
                        .map(|(index, (value, label))| {
                            let chosen = value == current;
                            let choose = choose.clone();
                            div()
                                .id((id, index))
                                .px_2p5()
                                .py_0p5()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .map(|this| {
                                    if chosen {
                                        this.bg(theme.accent)
                                            .font_medium()
                                            .text_color(theme.accent_foreground)
                                    } else {
                                        this.text_color(theme.muted_foreground)
                                            .hover(|this| this.text_color(theme.foreground))
                                    }
                                })
                                .on_click(move |_, _, cx| {
                                    if !chosen {
                                        choose(value.clone(), cx);
                                    }
                                })
                                .child(label)
                        }),
                ),
        )
        .into_any_element()
}

/// The title of the task that sent a message, for its mark in the
/// conversation.
pub fn task_title(task: &ScheduledTaskId, cx: &App) -> Option<String> {
    match cx.try_global::<ScheduledTasksShown>() {
        Some(ScheduledTasksShown(Some(ScheduledState::Loaded(list)))) => list
            .tasks
            .iter()
            .find(|candidate| &candidate.id == task)
            .map(|task| task.title.clone()),
        _ => None,
    }
}

/// Where a task stands, as its row says: why a policy blocks it, paused,
/// waiting for its webhook, or when it runs next.
pub fn task_state(task: &ScheduledTask, now: Timestamp, cx: &App) -> String {
    let st = t(cx);
    let locale = text::locale(cx);
    if let Some(reason) = &task.blocked_by_policy {
        reason.clone()
    } else if !task.enabled {
        st.paused.to_owned()
    } else if task.schedule == Schedule::Webhook {
        st.listening.to_owned()
    } else {
        match task
            .next_run_at
            .as_deref()
            .and_then(|at| at.parse::<Timestamp>().ok())
        {
            Some(at) => (st.next_run)(
                &schedules::time_until(at, now, locale).unwrap_or_else(|| st.due.to_owned()),
            ),
            None => st.not_scheduled.to_owned(),
        }
    }
}

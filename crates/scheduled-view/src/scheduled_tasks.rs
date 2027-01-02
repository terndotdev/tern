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
use tern_scheduled::schedule::{self as schedules, Kind};

use crate::content::{self, Content};
use crate::host::{ScheduledState, ServerId, TaskChoices};
use crate::pickers;
use crate::schedule_editor::{Changed, ScheduleEditor, segmented, zone_label};
use crate::text::t;
use tern_scheduled::server::ScheduledTaskCall;
use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::text;

/// The zone the server runs fixed times in, when it said and tern knows it.
fn server_zone(list: &ScheduledTaskList) -> Option<TimeZone> {
    list.time_zone
        .as_deref()
        .and_then(|name| TimeZone::get(name).ok())
}

/// The active server's tasks, as the settings page shows them.
pub struct ScheduledTasksView {
    content: Entity<Content>,
    /// Why the last change to a task failed.
    error: Option<SharedString>,
    /// Tasks with a change on its way, whose controls wait for it.
    busy: HashSet<ScheduledTaskId>,
    _shown: Subscription,
    /// Redraws the times until the next runs.
    _tick: Task<()>,
}

impl ScheduledTasksView {
    pub fn new(content: Entity<Content>, cx: &mut Context<Self>) -> Self {
        let shown = cx.observe(&content, |_, _, cx| cx.notify());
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
            content,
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
        let zone = match self.content.read(cx).tasks() {
            Some(ScheduledState::Loaded(list)) => server_zone(list),
            _ => None,
        };
        let content = self.content.clone();
        let form = cx.new(|cx| TaskForm::new(task, zone, content, window, cx));
        open_form_dialog(form, window, cx);
    }

    /// Sends `call` for `task`, and shows why it failed if it does.
    fn send(&mut self, task: ScheduledTaskId, call: ScheduledTaskCall, cx: &mut Context<Self>) {
        let Some(answer) = content::call(&self.content, call, cx) else {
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
        let content = self.content.clone();
        let server = content.read(cx).server().cloned();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (id, server, view, t) = (id.clone(), server.clone(), view.clone(), t(cx));
            let content = content.clone();
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_title)
                .description((t.delete_body)(&title))
                .ok_text(t.delete_button)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    if !content.read(cx).is_on_screen(server.as_ref()) {
                        return true;
                    }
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
        let content = self.content.read(cx);
        let latest = content.latest_run(&task.id).cloned();
        let view = cx.weak_entity();
        let menu_task = task.clone();
        let server = content.server().cloned();
        let content = self.content.clone();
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
                    let (view, task, server) = (view.clone(), menu_task.clone(), server.clone());
                    let content = content.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        // The menu stays open when another server becomes active.
                        if content.read(cx).is_on_screen(server.as_ref()) {
                            // The settings page outlives its menus.
                            let _ = view.update(cx, |view, cx| action(view, &task, window, cx));
                        }
                    }
                };
                let (open, on_server) = (latest.clone(), server.clone());
                let of = content.clone();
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
                        .on_click(move |_, _, cx| {
                            if let Some(thread) = open.clone()
                                && of.read(cx).is_on_screen(on_server.as_ref())
                            {
                                content::open_thread(&of, thread, cx);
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
        let content = self.content.read(cx);
        let (state, connected) = (content.tasks().cloned(), content.choices().connected);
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
    content: Entity<Content>,
    /// The task being edited, `None` for a new one.
    editing: Option<ScheduledTask>,
    /// The server it is on, or is created on: the active one as the form
    /// opened.
    server: Option<ServerId>,
    /// What that server offers, as it last was active.
    choices: TaskChoices,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    schedule: Entity<ScheduleEditor>,
    project: Option<ProjectId>,
    /// The model the user chose. A new task takes its project's.
    model: Option<ModelSelection>,
    runtime_mode: String,
    interaction_mode: String,
    place: Place,
    /// The project's default branch, which a new worktree starts from, and
    /// whether its folder is a repository, once listed.
    refs: Option<(ProjectId, Option<String>, bool)>,
    enabled: bool,
    error: Option<SharedString>,
    saving: bool,
    _typing: [Subscription; 3],
    _refs: Option<Task<()>>,
}

impl TaskForm {
    fn new(
        task: Option<ScheduledTask>,
        zone: Option<TimeZone>,
        content: Entity<Content>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let st = t(cx);
        let title = task
            .as_ref()
            .map_or(String::new(), |task| task.title.clone());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(st.name_placeholder)
                .default_value(title)
        });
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
        const KINDS: &[Kind] = &[Kind::Fixed, Kind::Once, Kind::Interval];
        let saved = task.as_ref().map(|task| &task.schedule);
        let schedule = cx.new(|cx| ScheduleEditor::new(saved, KINDS, zone, window, cx));
        let typing = [
            cx.subscribe(&name, |this, _, event, cx| this.typed(event, cx)),
            cx.subscribe(&prompt, |this, _, event, cx| this.typed(event, cx)),
            cx.subscribe(&schedule, |this, _, _: &Changed, cx| this.changed(cx)),
        ];
        let server = content.read(cx).server().cloned();
        let choices = content.read(cx).choices().clone();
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
            content,
            server,
            choices,
            name,
            prompt,
            schedule,
            project: None,
            place,
            refs: None,
            error: None,
            saving: false,
            _typing: typing,
            _refs: None,
        };
        form.set_project(project, cx);
        form
    }

    /// Whether the task's server is the active one.
    fn is_here(&self, cx: &App) -> bool {
        self.content.read(cx).is_on_screen(self.server.as_ref())
    }

    fn typed(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        if let InputEvent::Change = event {
            self.changed(cx);
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    /// Moves the task to `project`, and finds the branch its worktrees
    /// start from, which only the task's server knows.
    fn set_project(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.project == project || !self.is_here(cx) {
            return;
        }
        self.project = project.clone();
        self.error = None;
        let Some(project) = project else {
            return;
        };
        let Some(root) = self
            .choices
            .projects
            .iter()
            .find(|candidate| candidate.id == project)
            .map(|project| project.root.clone())
        else {
            return;
        };
        let Some(answer) = content::find_base(&self.content, root, cx) else {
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
    fn model(&self) -> Option<ModelSelection> {
        let default = || self.choices.defaults.get(self.project.as_ref()?).cloned();
        self.model.clone().or_else(default)
    }

    fn model_choice<'a>(&self, choices: &'a TaskChoices) -> Option<&'a ModelChoice> {
        let model = self.model()?;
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
        if self.saving || !self.is_here(cx) {
            return;
        }
        let st = t(cx);
        let locale = text::locale(cx);
        let title = self.name.read(cx).value().trim().to_owned();
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let model = self.model();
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
        let schedule = match self.schedule.read(cx).schedule() {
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
        let save = ScheduledTaskCall::Upsert(Box::new(input));
        let Some(answer) = content::call(&self.content, save, cx) else {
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

    fn render_project(&self, choices: &TaskChoices, cx: &mut Context<Self>) -> AnyElement {
        let form = cx.weak_entity();
        pickers::project(
            "task-project",
            &choices.projects,
            self.project.as_ref(),
            t(cx).choose_project,
            move |id, cx| {
                // The dialog outlives its menus.
                let _ = form.update(cx, |form, cx| form.set_project(Some(id), cx));
            },
        )
    }

    fn render_model(&self, choices: &TaskChoices, cx: &mut Context<Self>) -> AnyElement {
        let st = t(cx);
        let locale = text::locale(cx);
        let chosen = self.model_choice(choices).cloned();
        let form = cx.weak_entity();
        let model = pickers::model(
            "task-model",
            &choices.models,
            self.model().as_ref(),
            st.no_model,
            move |picked, cx| {
                let _ = form.update(cx, |form, cx| {
                    let current = form.model();
                    let model = content::pick_model(&form.content, picked, current.as_ref(), cx);
                    form.model = Some(model);
                    // A mode its provider lacks would fail each run.
                    let supported = modes::runtime_modes(picked.runtime_modes.as_deref());
                    if !supported.iter().any(|mode| mode.id == form.runtime_mode)
                        && let Some(mode) = supported.last()
                    {
                        form.runtime_mode = mode.id.to_owned();
                    }
                    if !picked.plan_mode {
                        form.interaction_mode = modes::DEFAULT_INTERACTION_MODE.to_owned();
                    }
                    cx.notify();
                });
            },
        );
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
}

impl Render for TaskForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = t(cx);
        if self.is_here(cx) {
            self.choices = self.content.read(cx).choices().clone();
        }
        let choices = self.choices.clone();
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
        let schedule = self.schedule.clone().into_any_element();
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
        let note = read_only.then(|| {
            div()
                .text_xs()
                .text_color(theme.warning)
                .child(st.webhook_read_only)
                .into_any_element()
        });
        let error = self.error.clone().map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
                .into_any_element()
        });
        let fields = [
            section(st.name, Input::new(&self.name).into_any_element()),
            section(st.prompt, Textarea::new(&self.prompt).into_any_element()),
            h_flex()
                .items_start()
                .gap_3()
                .child(div().flex_1().min_w_0().child(section(st.project, project)))
                .child(div().flex_none().child(section(st.workspace, place))),
            section(st.model, model),
            section(st.schedule, schedule),
            enabled,
        ]
        .map(IntoElement::into_any_element);
        tern_ui::surfaces::form_body(
            "task-form",
            note.into_iter().chain(fields).chain(error),
            window,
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
        let ready = !read_only && !saving;
        let here = state.is_here(cx);
        let save = form.clone();
        let confirm = Button::new("save-task")
            .primary()
            .label(confirm)
            .loading(saving)
            .disabled(!ready || !here)
            .on_click(move |_, window, cx| save.update(cx, |form, cx| form.save(window, cx)));
        let elsewhere = (ready && !here).then(|| t.server_changed.into());
        let footer = tern_ui::surfaces::form_footer(elsewhere, t.cancel, confirm, cx);
        tern_ui::surfaces::dialog(dialog, title, form.clone(), cx).footer(footer)
    });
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

#[cfg(test)]
mod tests;

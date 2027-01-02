//! The dialog that has a workflow run, now or on a schedule: what its template
//! asks for, in the template's own order, then the agents that do its steps.
//! For a schedule, its name and when it starts runs stand around that.
//!
//! - What it takes is read from the server as the dialog opens
//!   (`tern_scheduled::workflows::launch`), so a definition starts as it was
//!   approved last.
//! - What the user has not picked follows the project: its own model works
//!   first.
//! - The dialog stays open until the server answered, and then the run or the
//!   schedule opens.
//! - All of it is about the server that was active as the dialog opened. While
//!   another one is, the form keeps what was filled in and sends nothing.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use tern_protocol::ids::ProjectId;
use tern_protocol::scheduled_task::Schedule;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    MAX_WORKFLOW_INTERVAL_MS, WorkflowInputKind, WorkflowTemplate, WorkflowTemplateInput,
    WorkflowTrigger,
};
use tern_scheduled::schedule::Kind;
use tern_scheduled::workflows::launch::{
    self, Filled, Missing, Offered, Scheduling, Startable, Starts, Unready, Why,
};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure};
use tern_ui::surfaces;

use super::question::aside;
use super::run::{note, skeleton};
use super::{Go, Link, names};
use crate::host::{ServerId, TaskChoices};
use crate::pickers;
use crate::schedule_editor::{Changed, ScheduleEditor};
use text::t;

mod text;

/// The longest text that a field of one line takes, in UTF-16 units.
const ONE_LINE: u32 = 200;

/// The kinds of schedule that start a workflow.
const KINDS: &[Kind] = &[Kind::Fixed, Kind::Interval];

/// What the dialog is there for.
#[derive(Clone)]
pub(super) enum Purpose {
    /// A run now, in the project given at first.
    Start(Option<ProjectId>),
    /// A new schedule.
    Schedule,
    Edit(Box<WorkflowTrigger>),
}

/// Leads to what the server made of the form, once the dialog closed.
type Finish = Box<dyn Fn(Done, &mut App)>;

/// Opens the dialog that has `workflow` run, which goes by `title`. The page
/// then goes from `pane` to the run that started or the schedule it saved.
pub(super) fn open<P: EventEmitter<Go>>(
    app: Rc<Link>,
    workflow: String,
    title: SharedString,
    purpose: Purpose,
    pane: WeakEntity<P>,
    window: &mut Window,
    cx: &mut App,
) {
    let finish: Finish = Box::new(move |done, cx| {
        if let Some(go) = Go::to(done) {
            // The page can have gone with the dialog open.
            let _ = pane.update(cx, |_, cx| cx.emit(go));
        }
    });
    let launcher = cx.new(|cx| {
        let given = match &purpose {
            Purpose::Start(project) => project.clone(),
            _ => None,
        };
        let mut launcher = Launcher {
            server: app.server(cx),
            current: given.or_else(|| app.current_project(cx)),
            app,
            offer: Offer::default(),
            workflow,
            title,
            purpose,
            form: None,
            arrives: true,
            starts: Starts::default(),
            sending: false,
            error: None,
            finish,
        };
        launcher.read(window, cx);
        launcher
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        launcher.update(cx, |launcher, cx| launcher.focus_first(window, cx));
        let text = t(cx);
        let state = launcher.read(cx);
        let send = launcher.clone();
        let (title, confirm) = match &state.purpose {
            Purpose::Start(_) => (state.title.clone(), text.start),
            Purpose::Schedule => (text.new_schedule.into(), text.create),
            Purpose::Edit(_) => (text.edit_schedule.into(), text.save),
        };
        let confirm = Button::new("launcher-send")
            .debug_selector(|| "launcher-send".into())
            .primary()
            .label(confirm)
            .loading(state.sending)
            .disabled(state.sending || !state.is_ready(cx))
            .on_click(move |_, window, cx| {
                send.update(cx, |launcher, cx| launcher.send(window, cx))
            });
        let footer = surfaces::form_footer(state.problem(cx), text.cancel, confirm, cx);
        surfaces::dialog(dialog, title, launcher.clone(), cx).footer(footer)
    });
}

struct Launcher {
    app: Rc<Link>,
    /// The server that is to run the workflow or keep the schedule.
    server: Option<ServerId>,
    /// The project of it that the user started from, or came from.
    current: Option<ProjectId>,
    offer: Offer,
    workflow: String,
    /// What the workflow is called.
    title: SharedString,
    purpose: Purpose,
    /// `None` until the server said what the workflow takes.
    form: Option<Result<Form, Unready>>,
    /// Whether the keys are yet to go to the first field.
    arrives: bool,
    starts: Starts,
    sending: bool,
    error: Option<SharedString>,
    finish: Finish,
}

/// What the launcher's server has for a run, as it last was the active one.
#[derive(Default)]
struct Offer {
    choices: TaskChoices,
    /// The model a new thread starts with in the project the form names.
    own: Option<ModelSelection>,
}

/// What the user fills in.
struct Form {
    filled: Filled,
    /// The text of each input that is one, by its name.
    written: Vec<(String, Field)>,
    /// `None` for a run that starts now.
    schedule: Option<Scheduled>,
    _typing: Vec<Subscription>,
}

/// What a schedule has besides what its runs start with.
struct Scheduled {
    scheduling: Scheduling,
    name: Entity<InputState>,
    when: Entity<ScheduleEditor>,
}

/// Where the user writes an input: a line, or as many as it takes.
enum Field {
    Line(Entity<InputState>),
    Text(Entity<TextareaState>),
}

impl Field {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::Line(input) => input.read(cx).value().to_string(),
            Self::Text(input) => input.read(cx).value().to_string(),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = match self {
            Self::Line(input) => input.focus_handle(cx),
            Self::Text(input) => input.focus_handle(cx),
        };
        focus.focus(window, cx);
    }

    fn render(&self, name: String) -> AnyElement {
        match self {
            Self::Line(input) => Input::new(input).aria_label(name).into_any_element(),
            Self::Text(input) => Textarea::new(input).aria_label(name).into_any_element(),
        }
    }
}

/// What a start names now: what the user picked, or what stands in for it.
struct Chosen<'a> {
    project: Option<ProjectId>,
    agents: Vec<(&'a str, Option<ModelSelection>)>,
}

impl Form {
    fn new(
        startable: Startable,
        launcher: &Launcher,
        zone: Option<TimeZone>,
        window: &mut Window,
        cx: &mut Context<Launcher>,
    ) -> Self {
        let edited = match &launcher.purpose {
            Purpose::Edit(trigger) => Some(&**trigger),
            _ => None,
        };
        let (mut written, mut typing) = (Vec::new(), Vec::new());
        let inputs = startable.template().inputs.iter();
        for input in inputs.filter(|input| input.kind == WorkflowInputKind::Text) {
            let given = edited.and_then(|trigger| trigger.input.get(&input.name)?.as_str());
            let given = given.unwrap_or_default().to_owned();
            let field = match input.max_length {
                Some(most) if most <= ONE_LINE => {
                    let line = cx.new(|cx| InputState::new(window, cx).default_value(given));
                    typing.push(cx.subscribe(&line, |this, _, event, cx| this.typed(event, cx)));
                    Field::Line(line)
                }
                _ => {
                    let text = cx.new(|cx| {
                        let mut text = TextareaState::new(window, cx).auto_grow(3, 8);
                        text.set_value(given, window, cx);
                        text
                    });
                    typing.push(cx.subscribe(&text, |this, _, event, cx| this.typed(event, cx)));
                    Field::Text(text)
                }
            };
            written.push((input.name.clone(), field));
        }
        let schedule = (!matches!(launcher.purpose, Purpose::Start(_))).then(|| {
            let title = match edited {
                Some(trigger) => trigger.title.clone().into(),
                None => launcher.title.clone(),
            };
            let name = cx.new(|cx| InputState::new(window, cx).default_value(title));
            let saved = edited.map(|trigger| &trigger.schedule);
            let saved = saved.or(startable.template().schedule.as_ref());
            let when = cx.new(|cx| ScheduleEditor::new(saved, KINDS, zone, window, cx));
            typing.push(cx.subscribe(&name, |this, _, event, cx| this.typed(event, cx)));
            typing.push(cx.subscribe(&when, |this, _, _: &Changed, cx| this.changed(cx)));
            Scheduled {
                scheduling: edited.map_or_else(Scheduling::new, Scheduling::of),
                name,
                when,
            }
        });
        Self {
            filled: match edited {
                Some(trigger) => Filled::of(startable, &trigger.input),
                None => Filled::new(startable),
            },
            written,
            schedule,
            _typing: typing,
        }
    }

    fn template(&self) -> &WorkflowTemplate {
        self.filled.startable().template()
    }

    fn field(&self, input: &str) -> Option<&Field> {
        let mut written = self.written.iter();
        let (_, field) = written.find(|(name, _)| name == input)?;
        Some(field)
    }

    fn project<'a>(
        &'a self,
        choices: &'a TaskChoices,
        current: Option<&ProjectId>,
    ) -> Option<&'a ProjectId> {
        let listed = choices.projects.iter().map(|project| &project.id);
        self.filled.project(listed, current)
    }

    fn chosen(
        &self,
        app: &Link,
        offer: &Offer,
        current: Option<&ProjectId>,
        cx: &App,
    ) -> Chosen<'_> {
        let agents = self.filled.agents(&Offered {
            models: &offer.choices.models,
            own: offer.own.clone(),
            select: &|model| app.pick_model(model, None, cx),
        });
        Chosen {
            project: self.project(&offer.choices, current).cloned(),
            agents,
        }
    }
}

impl Launcher {
    /// Whether the launcher's server is the active one.
    fn is_here(&self, cx: &App) -> bool {
        self.app.is_on_screen(self.server.as_ref(), cx)
    }

    /// Takes in what the server has for a run now, unless another one is active
    /// and would answer for it.
    fn follow(&mut self, cx: &App) {
        if !self.is_here(cx) {
            return;
        }
        let choices = self.app.choices(cx).clone();
        let form = self.form.as_ref().and_then(|form| form.as_ref().ok());
        let project = form.and_then(|form| form.project(&choices, self.current.as_ref()));
        let own = project.and_then(|project| choices.defaults.get(project).cloned());
        self.offer = Offer { choices, own };
    }

    /// Asks the server what the workflow takes.
    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_here(cx) {
            return;
        }
        self.form = None;
        let answer = self.app.startable(&self.workflow, cx);
        // Another server can be active by the time this one answers.
        let autonomy = self.app.autonomy(cx);
        let zone = self.app.workflows(cx).and_then(Workflows::time_zone);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Closed, the dialog has nothing to show it in.
            let _ = this.update_in(cx, |this, window, cx| {
                let startable = match this.purpose {
                    Purpose::Start(_) => answer,
                    _ => answer.and_then(|startable| startable.on_schedule(autonomy)),
                };
                let form = startable.map(|startable| Form::new(startable, this, zone, window, cx));
                this.form = Some(form);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts the keys in the first field, once the dialog that has it is open.
    fn focus_first(&mut self, window: &mut Window, cx: &mut App) {
        let Some(Ok(form)) = self.form.as_ref().filter(|_| self.arrives) else {
            return;
        };
        if let Some((_, field)) = form.written.first() {
            field.focus(window, cx);
        }
        self.arrives = false;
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

    fn change(&mut self, change: impl FnOnce(&mut Filled), cx: &mut Context<Self>) {
        if let Some(Ok(form)) = &mut self.form {
            change(&mut form.filled);
        }
        self.changed(cx);
    }

    /// Has the run work in `project`, whose own model only its server knows.
    fn pick_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.is_here(cx) {
            self.change(|filled| filled.pick_project(project), cx);
        }
    }

    fn is_scheduled(&self) -> bool {
        !matches!(self.purpose, Purpose::Start(_))
    }

    fn is_connected(&self, cx: &App) -> bool {
        let workflows = self.app.workflows(cx);
        workflows.is_some_and(|workflows| match self.is_scheduled() {
            true => workflows.can_schedule(),
            false => *workflows.standing() == Standing::Loaded,
        })
    }

    /// Whether the server would start a run now. A schedule can be saved all the
    /// same, and starts runs once workflows are on.
    fn is_off(&self, cx: &App) -> bool {
        !self.is_scheduled() && !self.app.is_on(cx)
    }

    fn is_ready(&self, cx: &App) -> bool {
        let fills = matches!(self.form, Some(Ok(_)));
        fills && self.is_here(cx) && self.is_connected(cx) && !self.is_off(cx)
    }

    /// Why it cannot be sent, or came to nothing. What keeps the fields from
    /// showing stands in their place.
    fn problem(&self, cx: &App) -> Option<SharedString> {
        let text = t(cx);
        if !self.is_here(cx) {
            // What is on its way goes on where it was sent.
            let waits = !self.sending;
            return waits.then(|| (text.server_changed)(self.is_scheduled()).into());
        }
        let fills = matches!(self.form, Some(Ok(_)));
        self.error.clone().or_else(|| match fills {
            true if !self.is_connected(cx) => Some((text.offline)(self.is_scheduled()).into()),
            true if self.is_off(cx) => Some(text.off.into()),
            _ => None,
        })
    }

    /// What the form sends as it is filled in, or why nothing can be sent yet.
    /// A field that is at fault takes the keys.
    fn command(&mut self, window: &mut Window, cx: &mut App) -> Option<Result<Command, String>> {
        self.follow(cx);
        let Some(Ok(form)) = &self.form else {
            return None;
        };
        let text = t(cx);
        let chosen = form.chosen(&self.app, &self.offer, self.current.as_ref(), cx);
        let written = |input: &str| {
            let field = form.field(input);
            field.map_or_else(String::new, |field| field.value(cx))
        };
        let input = form
            .filled
            .input(chosen.project.as_ref(), &chosen.agents, written);
        let input = match input {
            Ok(input) => input,
            Err(Missing { input, why }) => {
                let name = names(&self.workflow, cx).input(&input);
                let missing = (text.missing)(name, why);
                if let (Some(field), Why::Empty | Why::TooLong(_)) = (form.field(&input), why) {
                    field.focus(window, cx);
                }
                return Some(Err(missing));
            }
        };
        let Some(schedule) = &form.schedule else {
            return Some(Ok(Command::Start(self.starts.next(&form.filled, input))));
        };
        let when = match schedule.when.read(cx).schedule() {
            Ok(Schedule::Interval { every_ms }) if every_ms > MAX_WORKFLOW_INTERVAL_MS => {
                return Some(Err(text.long_interval.to_owned()));
            }
            Ok(when) => when,
            Err(error) => {
                return Some(Err(error.message(tern_ui::text::locale(cx)).to_owned()));
            }
        };
        let name = schedule.name.read(cx).value();
        let name = match name.trim() {
            "" => &self.title,
            name => name,
        };
        let save = schedule.scheduling.save(&form.filled, input, name, when);
        Some(Ok(Command::SaveTrigger(save)))
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_ready(cx) || self.sending {
            return;
        }
        let command = match self.command(window, cx) {
            Some(Ok(command)) => command,
            Some(Err(why)) => {
                self.error = Some(why.into());
                cx.notify();
                return;
            }
            None => return,
        };
        let answer = self.app.carry_out(command, cx);
        self.sending = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Closed, the dialog leaves what came of it to the lists.
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match answer {
                    Ok(done) => {
                        window.close_dialog(cx);
                        // Another server's page has none of it.
                        if this.is_here(cx) {
                            (this.finish)(done, cx);
                        }
                    }
                    Err(failure) => {
                        let why = t(cx).unsent(&failure, this.is_scheduled());
                        this.error = Some(why.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Why there is nothing to fill in, with a button that asks again where that
    /// can help.
    fn render_unready(&self, unready: &Unready, cx: &Context<Self>) -> AnyElement {
        let text = t(cx);
        let line = match unready {
            Unready::Gone => text.gone.to_owned(),
            Unready::NeedsProject => text.needs_project.to_owned(),
            Unready::ManualOnly => (text.manual_only)(self.app.is_on(cx)).to_owned(),
            Unready::Failed(Failure::Offline | Failure::Unanswered) => {
                (text.offline)(self.is_scheduled()).to_owned()
            }
            Unready::Failed(Failure::Refused(refusal)) => (text.unread)(&refusal.message),
            Unready::Failed(Failure::Failed(reason)) => (text.unread)(reason),
        };
        let again = Button::new("launcher-again")
            .debug_selector(|| "launcher-again".into())
            .outline()
            .small()
            .label(text.try_again)
            .disabled(!self.is_here(cx) || !self.is_connected(cx))
            .on_click(cx.listener(|launcher, _, window, cx| launcher.read(window, cx)));
        note(cx.theme().danger, line)
            .debug_selector(|| "launcher-unready".into())
            .children((!matches!(unready, Unready::Gone | Unready::ManualOnly)).then_some(again))
            .into_any_element()
    }

    fn render_form(&self, form: &Form, cx: &Context<Self>) -> Vec<AnyElement> {
        let text = t(cx);
        let choices = &self.offer.choices;
        let chosen = form.chosen(&self.app, &self.offer, self.current.as_ref(), cx);
        let template = form.template();
        let names = names(&self.workflow, cx);
        let mut fields: Vec<AnyElement> = self
            .about(template, cx)
            .into_iter()
            .map(|line| aside(&line, cx).into_any_element())
            .collect();
        fields.extend(form.schedule.as_ref().map(|schedule| {
            let name = Input::new(&schedule.name).aria_label(text.name);
            section(text.name, name)
        }));
        for input in &template.inputs {
            let name = names.input(&input.name).to_owned();
            let control = match input.kind {
                WorkflowInputKind::Project => {
                    Some(self.render_project(choices, chosen.project.as_ref(), cx))
                }
                WorkflowInputKind::Text => form
                    .field(&input.name)
                    .map(|field| field.render(name.clone())),
                _ => None,
            };
            fields.extend(control.map(|control| labeled(input, name, control, cx)));
        }
        if !chosen.agents.is_empty() {
            let agents = launch::agents(template).zip(&chosen.agents);
            let agents = agents.map(|(input, (_, agent))| {
                self.render_agent(form, choices, input, agent.as_ref(), cx)
            });
            let agents = v_flex()
                .gap_2()
                .child(div().text_xs().font_medium().child(text.agents))
                .children(agents);
            fields.push(agents.into_any_element());
        }
        let when = form.schedule.as_ref();
        fields.extend(when.map(|schedule| section(text.schedule, schedule.when.clone())));
        fields
    }

    /// What the dialog is about, a line for each thing there is to know.
    fn about(&self, template: &WorkflowTemplate, cx: &App) -> Vec<String> {
        let text = t(cx);
        let version = template.version;
        match &self.purpose {
            Purpose::Start(_) => {
                let about = template.description.clone();
                let about = about.or_else(|| {
                    let names = names(&self.workflow, cx);
                    names.about().map(str::to_owned)
                });
                let defined = template.definition_hash.is_some();
                let version = defined.then(|| (text.version)(version));
                about.into_iter().chain(version).collect()
            }
            Purpose::Schedule => vec![(text.schedules)(&self.title)],
            Purpose::Edit(trigger) => {
                let newer = trigger.version != version;
                let newer = newer.then(|| (text.newer)(trigger.version, version));
                let about = (text.schedules)(&self.title);
                [about].into_iter().chain(newer).collect()
            }
        }
    }

    fn render_project(
        &self,
        choices: &TaskChoices,
        project: Option<&ProjectId>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let launcher = cx.weak_entity();
        pickers::project(
            "launcher-project",
            &choices.projects,
            project,
            t(cx).choose_project,
            move |project, cx| {
                // The dialog outlives its menus.
                let _ = launcher.update(cx, |launcher, cx| launcher.pick_project(project, cx));
            },
        )
    }

    /// What an agent does in the workflow, with the menu that picks another.
    fn render_agent(
        &self,
        form: &Form,
        choices: &TaskChoices,
        input: &WorkflowTemplateInput,
        agent: Option<&ModelSelection>,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let theme = cx.theme();
        let fitting = form
            .filled
            .startable()
            .fitting(&input.name, &choices.models);
        let none = fitting.is_empty();
        let (launcher, app, id) = (cx.weak_entity(), self.app.clone(), input.name.clone());
        let current = agent.cloned();
        let picker = pickers::model(
            format!("launcher-agent-{id}"),
            &fitting,
            agent,
            text.choose_agent,
            move |model, cx| {
                let agent = app.pick_model(model, current.as_ref(), cx);
                let _ = launcher.update(cx, |launcher, cx| {
                    launcher.change(|filled| filled.pick_agent(&id, agent), cx)
                });
            },
        );
        let name = names(&self.workflow, cx).input(&input.name).to_owned();
        let about = input.description.clone();
        h_flex()
            .items_start()
            .gap_3()
            .text_xs()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    // The first line stands beside the button.
                    .pt_1()
                    .child(name)
                    .children(
                        about.map(|about| div().text_color(theme.muted_foreground).child(about)),
                    )
                    .when(none, |line| {
                        line.child(div().text_color(theme.warning).child(text.no_agent))
                    }),
            )
            .child(div().flex_none().max_w(relative(0.6)).child(picker))
    }
}

/// `control` under what it is called.
fn section(name: &'static str, control: impl IntoElement) -> AnyElement {
    v_flex()
        .gap_1p5()
        .child(div().text_xs().font_medium().child(name))
        .child(control)
        .into_any_element()
}

/// `control` under what `input` is called and what its author says of it.
fn labeled(
    input: &WorkflowTemplateInput,
    name: String,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let optional = (!input.required).then(|| t(cx).optional);
    let about = input.description.clone();
    v_flex()
        .gap_1p5()
        .child(
            v_flex()
                .text_xs()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(div().font_medium().child(name))
                        .children(optional.map(|word| div().text_color(muted).child(word))),
                )
                .children(about.map(|about| div().text_color(muted).child(about))),
        )
        .child(control)
        .into_any_element()
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow(cx);
        let fields = match &self.form {
            None => vec![skeleton(t(cx).loading, cx).into_any_element()],
            Some(Err(unready)) => vec![self.render_unready(unready, cx)],
            Some(Ok(form)) => self.render_form(form, cx),
        };
        surfaces::form_body("launcher", fields, window)
    }
}

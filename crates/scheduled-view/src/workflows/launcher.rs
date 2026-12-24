//! The dialog that has a workflow run: what its template asks for, in the
//! template's own order, then the agents that do its steps.
//!
//! - What it takes is read from the server as the dialog opens
//!   (`tern_scheduled::workflows::launch`), so a definition starts as it was
//!   approved last.
//! - What the user has not picked follows the project: its own model works
//!   first.
//! - The dialog stays open until the server answered, and then the run opens.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{ProjectId, WorkflowRunId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{WorkflowInputKind, WorkflowTemplate, WorkflowTemplateInput};
use tern_scheduled::workflows::launch::{
    self, Filled, Missing, Offered, Startable, Starts, Unready, Why,
};
use tern_scheduled::workflows::state::Standing;
use tern_scheduled::workflows::{Command, Done, Failure};
use tern_ui::surfaces;

use super::question::aside;
use super::run::{note, skeleton};
use super::{Host, names};
use crate::host::{self, TaskChoices};
use crate::pickers;
use text::t;

mod text;

/// The longest text that a field of one line takes, in UTF-16 units.
const ONE_LINE: u32 = 200;

/// What happens with the run that started, once the dialog closed.
type Started = Rc<dyn Fn(WorkflowRunId, &mut Window, &mut App)>;

/// Opens the dialog that starts `workflow`, which goes by `title`.
pub(super) fn open(
    app: Rc<dyn Host>,
    workflow: String,
    title: SharedString,
    started: impl Fn(WorkflowRunId, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let started: Started = Rc::new(started);
    let launcher = cx.new(|cx| {
        let mut launcher = Launcher {
            app,
            workflow,
            form: None,
            arrives: true,
            starts: Starts::default(),
            sending: false,
            error: None,
            started,
        };
        launcher.read(window, cx);
        launcher
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        launcher.update(cx, |launcher, cx| launcher.focus_first(window, cx));
        let text = t(cx);
        let state = launcher.read(cx);
        let start = launcher.clone();
        let confirm = Button::new("start-workflow")
            .debug_selector(|| "launcher-start".into())
            .primary()
            .label(text.start)
            .loading(state.sending)
            .disabled(state.sending || !state.is_ready(cx))
            .on_click(move |_, window, cx| {
                start.update(cx, |launcher, cx| launcher.start(window, cx))
            });
        let footer = surfaces::form_footer(state.problem(cx), text.cancel, confirm, cx);
        surfaces::dialog(dialog, title.clone(), launcher.clone(), cx).footer(footer)
    });
}

struct Launcher {
    app: Rc<dyn Host>,
    workflow: String,
    /// `None` until the server said what the workflow takes.
    form: Option<Result<Form, Unready>>,
    /// Whether the keys are yet to go to the first field.
    arrives: bool,
    starts: Starts,
    sending: bool,
    error: Option<SharedString>,
    started: Started,
}

/// What the user fills in.
struct Form {
    filled: Filled,
    /// The text of each input that is one, by its name.
    written: Vec<(String, Field)>,
    _typing: Vec<Subscription>,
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
    fn new(startable: Startable, window: &mut Window, cx: &mut Context<Launcher>) -> Self {
        let (mut written, mut typing) = (Vec::new(), Vec::new());
        let inputs = startable.template().inputs.iter();
        for input in inputs.filter(|input| input.kind == WorkflowInputKind::Text) {
            let field = match input.max_length {
                Some(most) if most <= ONE_LINE => {
                    let line = cx.new(|cx| InputState::new(window, cx));
                    typing.push(cx.subscribe(&line, |this, _, event, cx| this.typed(event, cx)));
                    Field::Line(line)
                }
                _ => {
                    let text = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 8));
                    typing.push(cx.subscribe(&text, |this, _, event, cx| this.typed(event, cx)));
                    Field::Text(text)
                }
            };
            written.push((input.name.clone(), field));
        }
        Self {
            filled: Filled::new(startable),
            written,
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

    fn chosen(&self, choices: &TaskChoices, app: &dyn Host, cx: &App) -> Chosen<'_> {
        let current = app.current_project(cx);
        let listed = choices.projects.iter().map(|project| &project.id);
        let project = self.filled.project(listed, current.as_ref()).cloned();
        let agents = self.filled.agents(&Offered {
            models: &choices.models,
            own: project
                .as_ref()
                .and_then(|project| host::default_task_model(project, cx)),
            select: &|model| host::task_model(model, None, cx),
        });
        Chosen { project, agents }
    }
}

impl Launcher {
    /// Asks the server what the workflow takes.
    fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        let answer = self.app.startable(&self.workflow, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Closed, the dialog has nothing to show it in.
            let _ = this.update_in(cx, |this, window, cx| {
                let form = answer.map(|startable| Form::new(startable, window, cx));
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
            self.error = None;
            cx.notify();
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Filled), cx: &mut Context<Self>) {
        if let Some(Ok(form)) = &mut self.form {
            change(&mut form.filled);
        }
        self.error = None;
        cx.notify();
    }

    fn is_connected(&self, cx: &App) -> bool {
        let workflows = self.app.workflows(cx);
        workflows.is_some_and(|workflows| *workflows.standing() == Standing::Loaded)
    }

    fn is_ready(&self, cx: &App) -> bool {
        matches!(self.form, Some(Ok(_))) && self.is_connected(cx) && self.app.is_on(cx)
    }

    /// Why it cannot start, or did not. What keeps the fields from showing
    /// stands in their place.
    fn problem(&self, cx: &App) -> Option<SharedString> {
        let text = t(cx);
        let fills = matches!(self.form, Some(Ok(_)));
        self.error.clone().or_else(|| match fills {
            true if !self.is_connected(cx) => Some(text.offline.into()),
            true if !self.app.is_on(cx) => Some(text.off.into()),
            _ => None,
        })
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self.is_ready(cx) && !self.sending;
        let Some(Ok(form)) = self.form.as_ref().filter(|_| ready) else {
            return;
        };
        let choices = host::task_choices(cx);
        let chosen = form.chosen(&choices, &*self.app, cx);
        let written = |input: &str| form.field(input).map_or_else(String::new, |f| f.value(cx));
        let input = form
            .filled
            .input(chosen.project.as_ref(), &chosen.agents, written);
        let input = match input {
            Ok(input) => input,
            Err(Missing { input, why }) => {
                let name = names(&self.workflow, cx).input(&input).to_owned();
                self.error = Some((t(cx).missing)(&name, why).into());
                if let (Some(field), Why::Empty | Why::TooLong(_)) = (form.field(&input), why) {
                    field.focus(window, cx);
                }
                cx.notify();
                return;
            }
        };
        let start = self.starts.next(&form.filled, input);
        let answer = self.app.carry_out(Command::Start(start), cx);
        self.sending = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Closed, the dialog leaves the run to the list.
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match answer {
                    Ok(Done::Started(run)) => {
                        window.close_dialog(cx);
                        (this.started)(run.run_id, window, cx);
                    }
                    // Nothing else comes of a start.
                    Ok(_) => window.close_dialog(cx),
                    Err(failure) => this.error = Some(t(cx).unstarted(&failure).into()),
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
            Unready::Failed(Failure::Offline | Failure::Unanswered) => text.offline.to_owned(),
            Unready::Failed(Failure::Refused(refusal)) => (text.unread)(&refusal.message),
            Unready::Failed(Failure::Failed(reason)) => (text.unread)(reason),
        };
        let again = Button::new("launcher-again")
            .debug_selector(|| "launcher-again".into())
            .outline()
            .small()
            .label(text.try_again)
            .disabled(!self.is_connected(cx))
            .on_click(cx.listener(|launcher, _, window, cx| launcher.read(window, cx)));
        note(cx.theme().danger, line)
            .debug_selector(|| "launcher-unready".into())
            .children((*unready != Unready::Gone).then_some(again))
            .into_any_element()
    }

    fn render_form(&self, form: &Form, cx: &Context<Self>) -> Vec<AnyElement> {
        let text = t(cx);
        let choices = host::task_choices(cx);
        let chosen = form.chosen(&choices, &*self.app, cx);
        let template = form.template();
        let names = names(&self.workflow, cx);
        let about = template.description.as_deref().or(names.about());
        let version = template.definition_hash.as_ref();
        let version = version.map(|_| (text.version)(template.version));
        let about = about.map(str::to_owned).into_iter().chain(version);
        let mut fields: Vec<AnyElement> = about
            .map(|line| aside(&line, cx).into_any_element())
            .collect();
        for input in &template.inputs {
            let name = names.input(&input.name).to_owned();
            let control = match input.kind {
                WorkflowInputKind::Project => {
                    Some(self.render_project(&choices, chosen.project.as_ref(), cx))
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
                self.render_agent(form, &choices, input, agent.as_ref(), cx)
            });
            let agents = v_flex()
                .gap_2()
                .child(div().text_xs().font_medium().child(text.agents))
                .children(agents);
            fields.push(agents.into_any_element());
        }
        fields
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
                let _ = launcher.update(cx, |launcher, cx| {
                    launcher.change(|filled| filled.pick_project(project), cx)
                });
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
        let (launcher, id) = (cx.weak_entity(), input.name.clone());
        let current = agent.cloned();
        let picker = pickers::model(
            format!("launcher-agent-{id}"),
            &fitting,
            agent,
            text.choose_agent,
            move |model, cx| {
                let agent = host::task_model(model, current.as_ref(), cx);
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
        let fields = match &self.form {
            None => vec![skeleton(t(cx).loading, cx).into_any_element()],
            Some(Err(unready)) => vec![self.render_unready(unready, cx)],
            Some(Ok(form)) => self.render_form(form, cx),
        };
        surfaces::form_body("launcher", fields, window)
    }
}

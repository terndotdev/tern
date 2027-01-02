//! The dialog that adds or edits a skill written in tern, or adds one to an
//! agent's own global skills.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::skills::CustomSkill;
use tern_providers::custom_skills::{Draft, Problem};

use super::Host;
use super::global::AgentSkills;
use super::text::{Text, text};
use crate::content::{Content, listed};

/// Where the form's skill goes.
pub(super) enum Target {
    /// With the skills written in tern, over the one saved by this name or as
    /// a new one.
    Tern(Option<String>),
    /// With the agent's own global skills, as a new one.
    Agent(Entity<AgentSkills>),
}

pub(super) struct SkillForm {
    /// What the form saves through.
    app: Rc<dyn Host>,
    /// The server on screen as it opened, which is the one it saves on.
    server: Option<String>,
    content: Entity<Content>,
    target: Target,
    /// The skills written in tern, so a name is not taken twice.
    saved: BTreeMap<String, CustomSkill>,
    name: Entity<InputState>,
    description: Entity<TextareaState>,
    instructions: Entity<TextareaState>,
    error: Option<SharedString>,
    saving: bool,
    _typing: Vec<Subscription>,
}

impl SkillForm {
    pub(super) fn new(
        app: Rc<dyn Host>,
        content: Entity<Content>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = text(cx);
        let saved = app.skills(cx).unwrap_or_default();
        let draft = match &target {
            Target::Tern(Some(name)) => saved
                .get(name)
                .map(|skill| Draft::from_saved(name, skill))
                .unwrap_or_default(),
            Target::Tern(None) | Target::Agent(_) => Draft::default(),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.name_placeholder)
                .default_value(draft.name.clone())
        });
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(2)
                .placeholder(t.description_placeholder)
                .default_value(draft.description.clone())
        });
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(10)
                .placeholder(t.instructions_placeholder)
                .default_value(draft.instructions.clone())
        });
        // A field typed into puts away the last complaint.
        let mut typing = vec![
            cx.subscribe(&name, |form: &mut Self, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    form.forget_error(cx);
                }
            }),
        ];
        for area in [&description, &instructions] {
            typing.push(
                cx.subscribe(area, |form: &mut Self, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        form.forget_error(cx);
                    }
                }),
            );
        }
        Self {
            server: app.server(cx),
            app,
            content,
            target,
            saved,
            name,
            description,
            instructions,
            error: None,
            saving: false,
            _typing: typing,
        }
    }

    fn forget_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// The form as a draft, from what its fields hold now.
    fn draft(&self, cx: &App) -> Draft {
        Draft {
            name: self.name.read(cx).value().to_string(),
            description: self.description.read(cx).value().to_string(),
            instructions: self.instructions.read(cx).value().to_string(),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let draft = self.draft(cx);
        let sent = match &self.target {
            Target::Tern(editing) => self.send(&draft, editing.as_deref(), cx),
            Target::Agent(skills) => {
                let skills = skills.clone();
                skills.update(cx, |skills, cx| skills.add(&draft, &self.saved, cx))
            }
        };
        let sent = match sent {
            Ok(sent) => sent,
            Err(problem) => {
                self.error = Some(complaint(&problem, text(cx)).into());
                cx.notify();
                return;
            }
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = sent.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves `draft` with the skills written in tern, over the one saved as
    /// `editing`.
    fn send(
        &self,
        draft: &Draft,
        editing: Option<&str>,
        cx: &Context<Self>,
    ) -> Result<Task<Result<(), SharedString>>, Problem> {
        let agents = listed(&self.content, cx).unwrap_or_default();
        let patch = draft.patch(editing, &self.saved, agents)?;
        let server = self.server.as_deref();
        let Some(answer) = server.and_then(|server| self.app.send(server, patch, cx)) else {
            return Ok(Task::ready(Err(text(cx).connect.into())));
        };
        Ok(cx.spawn(async move |_, cx| {
            let result = super::outcome(answer.await);
            result.map_err(|error| cx.update(|cx| (text(cx).save_failed)(&error).into()))
        }))
    }
}

/// What the form says about `problem`.
fn complaint(problem: &Problem, t: &Text) -> String {
    match problem {
        Problem::NameEmpty => t.name_empty.to_owned(),
        Problem::NameInvalid => t.name_invalid.to_owned(),
        Problem::NameTaken => t.name_taken.to_owned(),
        Problem::NameInTern => t.name_in_tern.to_owned(),
        Problem::NameUsedBy(agent) => (t.name_used_by)(agent),
        Problem::DescriptionEmpty => t.description_empty.to_owned(),
        Problem::DescriptionTooLong => t.description_too_long.to_owned(),
        Problem::InstructionsEmpty => t.instructions_empty.to_owned(),
        Problem::InstructionsTooLong => t.instructions_too_long.to_owned(),
    }
}

impl Render for SkillForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let theme = cx.theme();
        let section = |label: &'static str, help: &'static str, control: AnyElement| {
            v_flex()
                .gap_1p5()
                .child(div().text_xs().font_medium().child(label))
                .child(control)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(help),
                )
        };
        tern_ui::surfaces::form_body(
            "skill-form",
            [
                section(
                    t.name,
                    t.name_help,
                    Input::new(&self.name).into_any_element(),
                ),
                section(
                    t.description,
                    t.description_help,
                    Textarea::new(&self.description).into_any_element(),
                ),
                section(
                    t.instructions,
                    t.instructions_help,
                    Textarea::new(&self.instructions).into_any_element(),
                ),
            ]
            .map(IntoElement::into_any_element),
            window,
        )
    }
}

/// Opens `form` as a centered dialog.
pub(super) fn open(form: Entity<SkillForm>, window: &mut Window, cx: &mut App) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        let t = text(cx);
        let state = form.read(cx);
        let (title, confirm) = match &state.target {
            Target::Tern(Some(_)) => (t.edit_title.into(), t.save),
            Target::Tern(None) => (t.new_title.into(), t.create),
            Target::Agent(skills) => (skills.read(cx).add_title(cx), t.create),
        };
        let saving = state.saving;
        let save = form.clone();
        tern_ui::surfaces::dialog(dialog, title, form.clone(), cx).footer(
            tern_ui::surfaces::form_footer(
                state.error.clone(),
                t.cancel,
                Button::new("skill-save")
                    .primary()
                    .label(confirm)
                    .loading(saving)
                    .disabled(saving)
                    .on_click(move |_, window, cx| {
                        save.update(cx, |form, cx| form.save(window, cx))
                    }),
                cx,
            ),
        )
    });
}

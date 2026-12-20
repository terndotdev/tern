//! The dialog that adds or edits a skill.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::skills::CustomSkill;
use tern_providers::custom_skills::{Draft, Problem};

use super::text::{Text, text};
use super::{Host, providers};

pub(super) struct SkillForm {
    /// What the form saves through.
    app: Rc<dyn Host>,
    /// The saved name of the skill being edited, `None` for a new one.
    editing: Option<String>,
    /// The skills as saved, so a name is not taken twice.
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
        editing: Option<String>,
        saved: BTreeMap<String, CustomSkill>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = text(cx);
        let draft = editing
            .as_ref()
            .and_then(|name| Some(Draft::from_saved(name, saved.get(name)?)))
            .unwrap_or_default();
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
            app,
            editing,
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
        let t = text(cx);
        let agents = providers(cx).unwrap_or_default();
        let patch = match self
            .draft(cx)
            .patch(self.editing.as_deref(), &self.saved, agents)
        {
            Ok(patch) => patch,
            Err(problem) => {
                self.error = Some(complaint(&problem, t).into());
                cx.notify();
                return;
            }
        };
        let Some(answer) = self.app.send(patch, cx) else {
            self.error = Some(t.connect.into());
            cx.notify();
            return;
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = super::outcome(answer.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some((text(cx).save_failed)(&error).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// What the form says about `problem`.
fn complaint(problem: &Problem, t: &Text) -> String {
    match problem {
        Problem::NameEmpty => t.name_empty.to_owned(),
        Problem::NameInvalid => t.name_invalid.to_owned(),
        Problem::NameTaken => t.name_taken.to_owned(),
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
        let error = self
            .error
            .clone()
            .map(|error| div().text_xs().text_color(theme.danger).child(error));
        // The dialog stays within the window; its fields scroll.
        let height = window.viewport_size().height * 0.7;
        v_flex()
            .id("skill-form")
            .max_h(height)
            .overflow_y_scroll()
            // Room for a focused field's ring, which the scroll clips, with the
            // fields still lined up with the dialog's title.
            .m(px(-4.))
            .p_1()
            .gap_3()
            .child(section(
                t.name,
                t.name_help,
                Input::new(&self.name).into_any_element(),
            ))
            .child(section(
                t.description,
                t.description_help,
                Textarea::new(&self.description).into_any_element(),
            ))
            .child(section(
                t.instructions,
                t.instructions_help,
                Textarea::new(&self.instructions).into_any_element(),
            ))
            .children(error)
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
        let (title, confirm) = if state.editing.is_some() {
            (t.edit_title, t.save)
        } else {
            (t.new_title, t.create)
        };
        let saving = state.saving;
        let save = form.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title)
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("skill-save")
                            .primary()
                            .label(confirm)
                            .loading(saving)
                            .disabled(saving)
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.save(window, cx))
                            }),
                    ),
            )
    });
}

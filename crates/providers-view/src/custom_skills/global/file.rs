//! The dialog that shows one global skill's `SKILL.md` whole, and saves it
//! where the server may write. It is the file as it is, so what tern does not
//! know of, such as the tools a skill may use, stays in it.

#[cfg(test)]
mod tests;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::global_skills::{GlobalSkillInput, GlobalSkillText, UpdateGlobalSkillInput};
use tern_providers::global_skills::check_file;
use tern_ui::look;

use super::text::text;
use super::{AgentSkills, Call};

enum Opened {
    Loading,
    /// The text area, and the file as it was read.
    Text(Entity<TextareaState>, GlobalSkillText),
    Failed(SharedString),
}

pub(super) struct SkillFile {
    skills: Entity<AgentSkills>,
    skill: GlobalSkillInput,
    editable: bool,
    opened: Opened,
    error: Option<SharedString>,
    saving: bool,
    _typing: Option<Subscription>,
}

impl SkillFile {
    fn new(
        skills: Entity<AgentSkills>,
        skill: GlobalSkillInput,
        editable: bool,
        read: Task<Result<GlobalSkillText, SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match read {
                    Ok(file) => this.show(file, window, cx),
                    Err(error) => this.opened = Opened::Failed(error),
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            skills,
            skill,
            editable,
            opened: Opened::Loading,
            error: None,
            saving: false,
            _typing: None,
        }
    }

    fn show(&mut self, file: GlobalSkillText, window: &mut Window, cx: &mut Context<Self>) {
        let area = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(18)
                .default_value(file.contents.clone())
        });
        // Typing puts away the last complaint.
        self._typing = Some(
            cx.subscribe(&area, |this: &mut Self, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event
                    && this.error.take().is_some()
                {
                    cx.notify();
                }
            }),
        );
        area.focus_handle(cx).focus(window, cx);
        self.opened = Opened::Text(area, file);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Opened::Text(area, read) = &self.opened else {
            return;
        };
        if self.saving || !self.editable {
            return;
        }
        let contents = area.read(cx).value().to_string();
        if contents == read.contents {
            window.close_dialog(cx);
            return;
        }
        if let Err(problem) = check_file(&contents) {
            self.error = Some(text(cx).file_problem(problem).into());
            cx.notify();
            return;
        }
        let update = Call::Update(UpdateGlobalSkillInput {
            instance_id: self.skill.instance_id.clone(),
            folder: self.skill.folder.clone(),
            name: self.skill.name.clone(),
            contents,
            revision: read.revision.clone(),
        });
        let saved = self
            .skills
            .update(cx, |skills, cx| skills.change(update, cx));
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let saved = saved.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match saved {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for SkillFile {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let theme = cx.theme();
        let state = |element: Div| div().w_full().h(px(200.)).child(element);
        let body = match &self.opened {
            Opened::Loading => state(look::loading_state(t.loading, cx)).into_any_element(),
            Opened::Failed(error) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(error.clone())
                .into_any_element(),
            Opened::Text(area, _) => Textarea::new(area)
                .readonly(!self.editable)
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .aria_label("SKILL.md")
                .into_any_element(),
        };
        let field = v_flex()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .child(format!("${}", self.skill.name)),
            )
            .child(body)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child((t.file_help)(&self.skill.folder)),
            );
        tern_ui::surfaces::form_body("global-skill-file", [field.into_any_element()], window)
    }
}

/// Opens the skill that `read` is reading as a centered dialog.
pub(super) fn open(
    skills: Entity<AgentSkills>,
    skill: GlobalSkillInput,
    editable: bool,
    read: Task<Result<GlobalSkillText, SharedString>>,
    window: &mut Window,
    cx: &mut App,
) {
    let file = cx.new(|cx| SkillFile::new(skills, skill, editable, read, window, cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        let (shared, t) = (super::super::text(cx), text(cx));
        let state = file.read(cx);
        let title = if editable {
            shared.edit_title
        } else {
            t.view_title
        };
        let footer = if editable && !matches!(state.opened, Opened::Failed(_)) {
            let (save, saving) = (file.clone(), state.saving);
            tern_ui::surfaces::form_footer(
                state.error.clone(),
                shared.cancel,
                Button::new("global-skill-save")
                    .primary()
                    .label(shared.save)
                    .loading(saving)
                    .disabled(saving || matches!(state.opened, Opened::Loading))
                    .on_click(move |_, window, cx| {
                        save.update(cx, |file, cx| file.save(window, cx))
                    }),
                cx,
            )
        } else {
            DialogFooter::new().child(tern_ui::surfaces::dialog_cancel(t.close))
        };
        tern_ui::surfaces::dialog(dialog, title, file.clone(), cx).footer(footer)
    });
}

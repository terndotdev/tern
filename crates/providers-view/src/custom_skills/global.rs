//! One agent's own global skills, open under its row: the folders the agent
//! reads them from, as the active server lists them, and what adds, shows,
//! edits and deletes them there.

mod file;
#[cfg(test)]
mod tests;
pub(super) mod text;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::global_skills::{
    CreateGlobalSkillInput, GlobalSkill, GlobalSkillInput, GlobalSkillText, GlobalSkills,
    GlobalSkillsFolder, GlobalSkillsInput, SkillAccess, UpdateGlobalSkillInput,
};
use tern_protocol::server::{ProviderSkill, ServerProvider};
use tern_protocol::skills::CustomSkill;
use tern_providers::custom_skills::{Draft, Problem};
use tern_providers::global_skills::Refusal;
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

use super::Host;
use super::form::{self, SkillForm, Target};
use crate::content::{Content, listed, on_providers};
use crate::host::AccountServer;
use text::text;

/// What tern asks of a server about an agent's own global skills. It answers
/// with the skills as they are then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    List(GlobalSkillsInput),
    Create(CreateGlobalSkillInput),
    Update(UpdateGlobalSkillInput),
    Delete(GlobalSkillInput),
}

/// The server's answer to a [`Call`]. The sender dropped means the connection
/// went away.
pub type Answer = oneshot::Receiver<Result<GlobalSkills, RpcError>>;

/// The whole `SKILL.md` of one skill, or why it could not be read.
pub type TextAnswer = oneshot::Receiver<Result<GlobalSkillText, RpcError>>;

/// What the server returned, or why it did not.
fn answered<T>(
    answer: Result<Result<T, RpcError>, oneshot::error::RecvError>,
) -> Result<T, Refusal> {
    answer
        .unwrap_or(Err(RpcError::Interrupted))
        .map_err(Refusal::from)
}

enum Found {
    Loading,
    Shown(GlobalSkills),
    Failed(SharedString),
}

/// The global skills of one agent, read when its row opens and again whenever
/// the server says the agent's skills changed.
pub(super) struct AgentSkills {
    app: Rc<dyn Host>,
    content: Entity<Content>,
    instance: String,
    /// The connection and the agent they were read from. Nothing here goes to
    /// another.
    server: AccountServer,
    found: Found,
    /// Counts what `found` was asked for, so a late list never replaces a
    /// newer one.
    asked: usize,
    /// The skills the agent's row had when the folders were last read.
    listed: Vec<ProviderSkill>,
    /// Skills being deleted, by their folder and name.
    deleting: HashSet<(String, String)>,
    /// Why the last deletion failed.
    error: Option<SharedString>,
    _observe: Subscription,
}

impl AgentSkills {
    /// The skills of `instance`, read from `server`.
    pub(super) fn new(
        app: Rc<dyn Host>,
        content: Entity<Content>,
        instance: String,
        server: AccountServer,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut skills = Self {
            app,
            instance,
            server,
            found: Found::Loading,
            asked: 0,
            listed: Vec::new(),
            deleting: HashSet::new(),
            error: None,
            _observe: on_providers(&content, cx, Self::follow),
            content,
        };
        if let Some(provider) = skills.provider(cx) {
            skills.listed = provider.skills.clone();
        }
        skills.load(cx);
        skills
    }

    /// Whether the active server and its agent are still the ones these
    /// skills were read from.
    pub(super) fn is_current(&self, cx: &App) -> bool {
        self.server.current(cx).is_some()
    }

    fn provider<'a>(&self, cx: &'a App) -> Option<&'a ServerProvider> {
        listed(&self.content, cx)?
            .iter()
            .find(|provider| provider.instance_id == self.instance)
    }

    /// Reads the folders again when the agent's row lists other skills.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(skills) = self.provider(cx).map(|provider| &provider.skills) else {
            return;
        };
        if *skills != self.listed {
            self.listed = skills.clone();
            self.load(cx);
        }
    }

    /// Lists the skills. What shows stays until the answer comes.
    fn load(&mut self, cx: &mut Context<Self>) {
        let list = Call::List(GlobalSkillsInput {
            instance_id: self.instance.clone(),
        });
        // The section closes these skills once their connection is gone.
        let Some(answer) = self.ask(list, cx) else {
            return;
        };
        self.asked += 1;
        let asked = self.asked;
        cx.spawn(async move |this, cx| {
            let found = answered(answer.await);
            let _ = this.update(cx, |this, cx| {
                if this.asked != asked {
                    return;
                }
                this.found = match found {
                    Ok(skills) => Found::Shown(skills),
                    Err(refusal) => Found::Failed(text(cx).refusal(&refusal).into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn ask(&self, call: Call, cx: &App) -> Option<Answer> {
        self.server.current(cx)?;
        self.app.global_skills(call, cx)
    }

    /// Sends `call`, a change, and shows the skills as they are after it. It
    /// comes to why it failed, in the window's language.
    fn change(&self, call: Call, cx: &mut Context<Self>) -> Task<Result<(), SharedString>> {
        let Some(answer) = self.ask(call, cx) else {
            return Task::ready(Err(text(cx).disconnected.into()));
        };
        cx.spawn(async move |this, cx| {
            let changed = answered(answer.await);
            this.update(cx, |this, cx| match changed {
                Ok(skills) => {
                    this.asked += 1;
                    this.found = Found::Shown(skills);
                    cx.notify();
                    Ok(())
                }
                Err(refusal) => {
                    // The list may be what was out of date.
                    this.load(cx);
                    Err(text(cx).refusal(&refusal).into())
                }
            })
            // Closed since, with whoever asked.
            .unwrap_or(Ok(()))
        })
    }

    /// Makes `draft` a skill of the agent's own. `saved` are the skills
    /// written in tern.
    pub(super) fn add(
        &self,
        draft: &Draft,
        saved: &BTreeMap<String, CustomSkill>,
        cx: &mut Context<Self>,
    ) -> Result<Task<Result<(), SharedString>>, Problem> {
        let (Some(provider), Found::Shown(own)) = (self.provider(cx), &self.found) else {
            return Ok(Task::ready(Err(text(cx).disconnected.into())));
        };
        let input = draft.global(provider, own, saved)?;
        Ok(self.change(Call::Create(input), cx))
    }

    /// Reads one skill whole.
    fn read_file(
        &self,
        skill: GlobalSkillInput,
        cx: &mut Context<Self>,
    ) -> Task<Result<GlobalSkillText, SharedString>> {
        let answer = self
            .server
            .current(cx)
            .and_then(|_| self.app.global_skill(skill, cx));
        let Some(answer) = answer else {
            return Task::ready(Err(text(cx).disconnected.into()));
        };
        cx.spawn(async move |this, cx| {
            let read = answered(answer.await);
            this.update(cx, |this, cx| {
                read.map_err(|refusal| {
                    this.load(cx);
                    text(cx).refusal(&refusal).into()
                })
            })
            .unwrap_or_else(|_| Err(SharedString::default()))
        })
    }

    /// The title of the form that adds a skill, which names the agent.
    pub(super) fn add_title(&self, cx: &App) -> SharedString {
        let name = self
            .provider(cx)
            .and_then(|provider| provider.display_name.as_deref())
            .unwrap_or(&self.instance);
        (text(cx).add_title)(name).into()
    }

    fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (app, content) = (self.app.clone(), self.content.clone());
        let target = Target::Agent(cx.entity());
        let form = cx.new(|cx| SkillForm::new(app, content, target, window, cx));
        form::open(form, window, cx);
    }

    fn input(&self, folder: &str, name: &str) -> GlobalSkillInput {
        GlobalSkillInput {
            instance_id: self.instance.clone(),
            folder: folder.to_owned(),
            name: name.to_owned(),
        }
    }

    fn open_file(
        &mut self,
        folder: &str,
        name: &str,
        access: SkillAccess,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (skills, skill) = (cx.entity(), self.input(folder, name));
        let read = self.read_file(skill.clone(), cx);
        let editable = access == SkillAccess::Edit;
        file::open(skills, skill, editable, read, window, cx);
    }

    fn confirm_delete(
        &mut self,
        folder: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (skills, skill) = (cx.entity(), self.input(folder, name));
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (skills, skill) = (skills.clone(), skill.clone());
            let (shared, t) = (super::text(cx), text(cx));
            let current = skills.read(cx).is_current(cx);
            let body = if current {
                (t.delete_body)(&skill.name, &skill.folder)
            } else {
                t.not_deleted.to_owned()
            };
            tern_ui::surfaces::alert(alert, cx)
                .title(shared.delete_title)
                .description(body)
                .ok_text(shared.delete)
                .cancel_text(shared.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    // Another server's skills now: the dialog says so.
                    if !skills.read(cx).is_current(cx) {
                        window.refresh();
                        return false;
                    }
                    skills.update(cx, |skills, cx| skills.delete(skill.clone(), cx));
                    true
                })
        });
    }

    fn delete(&mut self, skill: GlobalSkillInput, cx: &mut Context<Self>) {
        let key = (skill.folder.clone(), skill.name.clone());
        if !self.deleting.insert(key.clone()) {
            return;
        }
        self.error = None;
        cx.notify();
        let deleted = self.change(Call::Delete(skill), cx);
        cx.spawn(async move |this, cx| {
            let result = deleted.await;
            let _ = this.update(cx, |this, cx| {
                this.deleting.remove(&key);
                this.error = result.err();
                cx.notify();
            });
        })
        .detach();
    }

    /// One folder: its path, the button that adds a skill when it is the
    /// first, where a new one goes, and the skills in it.
    fn render_folder(
        &self,
        index: usize,
        folder: &GlobalSkillsFolder,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let note = match folder.access {
            SkillAccess::Edit => None,
            SkillAccess::ReadOnly => Some(t.folder_read_only),
            SkillAccess::Linked | SkillAccess::Unreadable => Some(t.folder_unreadable),
        };
        let add = (index == 0).then(|| {
            Button::new("global-skill-add")
                .outline()
                .xsmall()
                .icon(IconName::Plus)
                .label(super::text(cx).add)
                .disabled(folder.access != SkillAccess::Edit)
                .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx)))
        });
        let rows: Vec<AnyElement> = folder
            .skills
            .iter()
            .map(|skill| self.render_skill(index, &folder.path, skill, cx))
            .collect();
        let theme = cx.theme();
        let muted = |text: &'static str| {
            div()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        v_flex()
            .w_full()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(36.))
                    .gap_2()
                    .pl_3()
                    .pr_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(folder.path.clone()),
                    )
                    .children(add),
            )
            .children(note.map(muted))
            .when(
                rows.is_empty() && folder.access == SkillAccess::Edit,
                |this| this.child(muted(t.none)),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_skill(
        &self,
        index: usize,
        folder: &str,
        skill: &GlobalSkill,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let (name, access) = (skill.name.clone(), skill.access);
        // What cannot be opened says why in place of its description.
        let (opens, about) = match access {
            SkillAccess::Edit | SkillAccess::ReadOnly => (true, skill.description.clone()),
            SkillAccess::Linked => (false, Some(t.linked.to_owned())),
            SkillAccess::Unreadable => (false, Some(t.unreadable.to_owned())),
        };
        let deleting = self.deleting.contains(&(folder.to_owned(), name.clone()));
        let menu = opens.then(|| self.skill_menu(index, folder, &name, access, deleting, cx));
        let folder = folder.to_owned();
        let theme = cx.theme();
        h_flex()
            .id(SharedString::from(format!("global-skill-{index}-{name}")))
            .w_full()
            .min_h(px(44.))
            .gap_2()
            .pl_3()
            .pr_2()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .truncate()
                            .child(format!("${name}")),
                    )
                    .children(about.map(|about| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(about)
                    })),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .children((access == SkillAccess::ReadOnly).then(|| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.read_only)
                    }))
                    .children(menu.map(|menu| {
                        // A click on a control is not a click on the row.
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(menu)
                    })),
            )
            .when(opens && !deleting, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_file(&folder, &name, access, window, cx)
                    }))
            })
            .into_any_element()
    }

    /// The ⋯ menu of a skill that opens.
    fn skill_menu(
        &self,
        index: usize,
        folder: &str,
        name: &str,
        access: SkillAccess,
        deleting: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shared = super::text(cx);
        let skills = cx.weak_entity();
        let (folder, name) = (folder.to_owned(), name.to_owned());
        look::row_icon_button(
            SharedString::from(format!("global-skill-menu-{index}-{name}")),
            IconName::Ellipsis,
            shared.actions,
        )
        .disabled(deleting)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
            let shared = super::text(cx);
            let (label, icon) = if access == SkillAccess::Edit {
                (shared.edit, Lucide::Pencil)
            } else {
                (text(cx).view, Lucide::Eye)
            };
            let open = (skills.clone(), folder.clone(), name.clone());
            let menu = menu.item(PopupMenuItem::new(label).icon(icon).on_click(
                move |_, window, cx| {
                    let (skills, folder, name) = &open;
                    let _ = skills.update(cx, |skills, cx| {
                        skills.open_file(folder, name, access, window, cx)
                    });
                },
            ));
            if access != SkillAccess::Edit {
                return menu;
            }
            let delete = (skills.clone(), folder.clone(), name.clone());
            menu.separator().item(
                PopupMenuItem::new(shared.delete)
                    .icon(Lucide::Trash)
                    .on_click(move |_, window, cx| {
                        let (skills, folder, name) = &delete;
                        let _ = skills.update(cx, |skills, cx| {
                            skills.confirm_delete(folder, name, window, cx)
                        });
                    }),
            )
        })
    }
}

impl Render for AgentSkills {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let theme = cx.theme();
        let danger = |error: &SharedString| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(error.clone())
        };
        let error = self.error.as_ref().map(danger);
        let body = v_flex().w_full().pt_1().pb_1().gap_2().children(error);
        match &self.found {
            Found::Loading => body.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child(t.loading),
            ),
            Found::Failed(error) => body.child(danger(error)).child(
                h_flex().child(
                    Button::new("global-skills-retry")
                        .outline()
                        .xsmall()
                        .label(t.retry)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.found = Found::Loading;
                            this.load(cx);
                            cx.notify();
                        })),
                ),
            ),
            Found::Shown(skills) => {
                let folders: Vec<AnyElement> = skills
                    .folders
                    .iter()
                    .enumerate()
                    // A new skill goes to the first. Another shows for what is in it.
                    .filter(|(index, folder)| {
                        *index == 0
                            || !folder.skills.is_empty()
                            || folder.access == SkillAccess::Unreadable
                    })
                    .map(|(index, folder)| self.render_folder(index, folder, cx))
                    .collect();
                body.children(folders)
            }
        }
    }
}

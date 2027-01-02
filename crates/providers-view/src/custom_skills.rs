//! The Skills settings section: the skills the user writes in tern
//! (`serverSettings.customSkills`), listed, added, edited and deleted, and
//! the skills each of the active server's agents finds, with the agent's own
//! global ones to edit (`global`). The settings page shows it and puts its
//! functions in a [`Host`]; the agents come from a [`Content`].

mod form;
mod global;
mod text;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::global_skills::GlobalSkillInput;
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_protocol::skills::CustomSkill;
use tern_providers::custom_skills::{listed, lists_per_folder, receives};
use tern_providers::global_skills::manages;
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

use crate::content::{self, Content, on_providers};
use crate::host::AccountServer;
use global::AgentSkills;

pub use global::{Answer as GlobalAnswer, Call as GlobalCall, TextAnswer as GlobalTextAnswer};
pub use text::{Text, text};

/// What a change to the skills answers: the server's settings after it, or
/// why it failed. The sender dropped means the connection went away.
pub type Answer = oneshot::Receiver<Result<ServerSettings, RpcError>>;

/// What the section reads from the app and asks of it: the active server's
/// skills, the change that saves them, and its agents' own global skills.
pub trait Host {
    /// The skills written in tern on the active server, once it sent its
    /// settings.
    fn skills(&self, cx: &App) -> Option<BTreeMap<String, CustomSkill>>;
    /// Whether the active server keeps skills written in tern.
    fn supported(&self, cx: &App) -> bool;
    /// Whether the active server is connected, so it can take a change.
    fn connected(&self, cx: &App) -> bool;
    /// What names the active server, as [`Self::send`] takes it.
    fn server(&self, cx: &App) -> Option<String>;
    /// Sends `patch` of `serverSettings.customSkills` to `server`, whichever server is
    /// on screen by then. `None` when tern is not connected to it.
    fn send(
        &self,
        server: &str,
        patch: BTreeMap<String, Option<CustomSkill>>,
        cx: &App,
    ) -> Option<Answer>;
    /// Whether the active server reads and changes its agents' own global
    /// skills.
    fn manages_global_skills(&self, cx: &App) -> bool;
    /// Asks the active server for `call`. `None` when there is none to ask.
    fn global_skills(&self, call: GlobalCall, cx: &App) -> Option<GlobalAnswer>;
    /// Reads one global skill whole from the active server, as above.
    fn global_skill(&self, skill: GlobalSkillInput, cx: &App) -> Option<GlobalTextAnswer>;
    /// Draws the section again whenever the settings change.
    fn observe(&self, cx: &mut Context<SkillsView>) -> Vec<Subscription>;
}

/// The Skills section, which the settings page shows.
pub struct SkillsView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    content: Entity<Content>,
    /// Skills with a change on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why the last change failed.
    error: Option<SharedString>,
    /// The agents whose own global skills are open, by instance.
    open: HashMap<String, Entity<AgentSkills>>,
    _observe: Vec<Subscription>,
}

impl SkillsView {
    pub fn new(app: Rc<dyn Host>, content: Entity<Content>, cx: &mut Context<Self>) -> Self {
        let mut observe = app.observe(cx);
        observe.push(on_providers(&content, cx, |this, cx| {
            // Another server, or an agent set up anew, has other skills.
            this.open.retain(|_, skills| skills.read(cx).is_current(cx));
            cx.notify();
        }));
        Self {
            app,
            content,
            busy: HashSet::new(),
            error: None,
            open: HashMap::new(),
            _observe: observe,
        }
    }

    /// Opens the form for a new skill, or to edit the one saved as `name`.
    fn open_form(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (app, content) = (self.app.clone(), self.content.clone());
        let target = form::Target::Tern(name);
        let form = cx.new(|cx| form::SkillForm::new(app, content, target, window, cx));
        form::open(form, window, cx);
    }

    /// Opens the global skills of the agent `instance` under its row, or
    /// closes them.
    fn toggle(&mut self, instance: &str, cx: &mut Context<Self>) {
        cx.notify();
        if self.open.remove(instance).is_some() {
            return;
        }
        let Some(state) = self.content.read(cx).providers() else {
            return;
        };
        let server = AccountServer::new(state, Some(instance));
        let (app, content) = (self.app.clone(), self.content.clone());
        let id = instance.to_owned();
        let skills = cx.new(|cx| AgentSkills::new(app, content, id, server, cx));
        self.open.insert(instance.to_owned(), skills);
    }

    /// Sends `patch` for `name` to `server`, and shows why it failed if it does.
    fn change(
        &mut self,
        server: &str,
        name: String,
        patch: BTreeMap<String, Option<CustomSkill>>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.app.send(server, patch, cx) else {
            return;
        };
        self.error = None;
        self.busy.insert(name.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = outcome(answer.await);
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&name);
                if let Err(error) = result {
                    this.error = Some((text(cx).save_failed)(&error).into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_owned();
        let Some(server) = self.app.server(cx) else {
            return;
        };
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (server, view, t) = (server.clone(), view.clone(), text(cx));
            let name = name.clone();
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_title)
                .description((t.delete_body)(&name))
                .ok_text(t.delete)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let patch = BTreeMap::from([(name.clone(), None)]);
                    let name = name.clone();
                    // The settings page outlives its dialogs.
                    let _ = view.update(cx, |view, cx| view.change(&server, name, patch, cx));
                    true
                })
        });
    }

    fn render_skill(&self, name: &str, skill: &CustomSkill, cx: &mut Context<Self>) -> AnyElement {
        let t = text(cx);
        let busy = self.busy.contains(name);
        let view = cx.weak_entity();
        let menu_name = name.to_owned();
        let server = self.app.server(cx);
        let menu = Button::new(SharedString::from(format!("skill-menu-{name}")))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(t.actions)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = text(cx);
                let (edit_view, edit_name) = (view.clone(), menu_name.clone());
                let (delete_view, delete_name) = (view.clone(), menu_name.clone());
                // The menu stays open as another server comes on screen.
                let [edit_on, delete_on] = [server.clone(), server.clone()];
                menu.item(PopupMenuItem::new(t.edit).icon(Lucide::Pencil).on_click(
                    move |_, window, cx| {
                        let name = edit_name.clone();
                        let _ = edit_view.update(cx, |view, cx| {
                            if view.app.server(cx) == edit_on {
                                view.open_form(Some(name), window, cx);
                            }
                        });
                    },
                ))
                .separator()
                .item(PopupMenuItem::new(t.delete).icon(Lucide::Trash).on_click(
                    move |_, window, cx| {
                        let name = delete_name.clone();
                        let _ = delete_view.update(cx, |view, cx| {
                            if view.app.server(cx) == delete_on {
                                view.confirm_delete(&name, window, cx);
                            }
                        });
                    },
                ))
            });
        let theme = cx.theme();
        let edit_name = name.to_owned();
        h_flex()
            .id(SharedString::from(format!("skill-{name}")))
            .w_full()
            .min_h(px(64.))
            .gap_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_form(Some(edit_name.clone()), window, cx)
            }))
            .child(
                div()
                    .flex_none()
                    .self_start()
                    .pt_0p5()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::BookOpen).size_4()),
            )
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
                            .child(format!("${name}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(skill.description.clone()),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    // A click on a control is not a click on the row.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(menu),
            )
            .into_any_element()
    }

    /// The skills each of the server's agents finds, whether it gets the ones
    /// written in tern, `saved`, and its own global ones to edit.
    fn render_agents(
        &self,
        saved: &BTreeMap<String, CustomSkill>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        let rows: Vec<AnyElement> = match content::listed(&self.content, cx) {
            None => vec![
                div()
                    .py_2p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.agents_none)
                    .into_any_element(),
            ],
            Some(providers) => providers
                .iter()
                .filter(|provider| provider.availability.as_deref() != Some("unavailable"))
                .map(|provider| self.render_agent(provider, saved, cx))
                .collect(),
        };
        let help = |text: &'static str| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let old = !self.app.manages_global_skills(cx);
        v_flex()
            .w_full()
            .pt_6()
            .gap_1()
            .child(div().text_sm().font_medium().child(t.agents_title))
            .child(
                v_flex()
                    .pb_2()
                    .gap_0p5()
                    .child(help(t.agents_help))
                    .children(old.then(|| help(global::text::text(cx).old_server))),
            )
            .child(
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(rows),
            )
            .into_any_element()
    }

    /// One agent: its name, whether it gets the skills written in tern, the
    /// names of the skills it has, those among them, and its global skills.
    fn render_agent(
        &self,
        provider: &ServerProvider,
        saved: &BTreeMap<String, CustomSkill>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        let skills = listed(provider, saved);
        let count = if !skills.is_empty() {
            (t.skill_count)(skills.len())
        } else if lists_per_folder(provider) {
            t.per_folder.to_owned()
        } else {
            t.no_skills.to_owned()
        };
        let names = (!skills.is_empty()).then(|| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .font_family(theme.mono_font_family.clone())
                .line_clamp(3)
                .text_ellipsis()
                .child(skills.join(", "))
                .into_any_element()
        });
        let (edit, opened) = self.render_global(provider, cx);
        crate::agent_row::agent_row(
            provider,
            receives(provider),
            crate::agent_row::Status {
                turned_off: t.turned_off,
                reaches: t.reaches,
                does_not_reach: t.does_not_reach,
            },
            count,
            names.into_iter().chain(edit),
            opened,
            cx,
        )
    }

    /// The button that opens `provider`'s own global skills, or why there is
    /// none, and the skills once they are open.
    fn render_global(
        &self,
        provider: &ServerProvider,
        cx: &Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        // The heading says so once for every agent.
        if !self.app.manages_global_skills(cx) {
            return (None, None);
        }
        let t = global::text::text(cx);
        if !manages(provider) {
            let why = div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t.not_managed);
            return (Some(why.into_any_element()), None);
        }
        let instance = provider.instance_id.clone();
        let open = self.open.get(&instance);
        let button = Button::new(SharedString::from(format!("global-skills-{instance}")))
            .ghost()
            .xsmall()
            .icon(if open.is_some() {
                Lucide::ChevronDown
            } else {
                Lucide::ChevronRight
            })
            .label(t.open)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&instance, cx)));
        // The chevron stands under the agent's name, past the button's padding.
        let button = h_flex().ml(px(-5.)).child(button).into_any_element();
        let opened = open.map(|skills| skills.clone().into_any_element());
        (Some(button), opened)
    }
}

impl Render for SkillsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let saved = self.app.skills(cx);
        let connected = saved.is_some() && self.app.connected(cx);
        let supported = self.app.supported(cx);
        let add = Button::new("skill-add")
            .primary()
            .small()
            .icon(IconName::Plus)
            .label(t.add)
            .disabled(!connected || !supported)
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)));
        let theme = cx.theme();
        let error = self.error.clone().map(|error| {
            div()
                .w_full()
                .py_2()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
        });
        let placeholder = |element: Div| div().w_full().h(px(240.)).child(element);
        let body = match saved.clone().filter(|_| connected) {
            None => placeholder(look::empty_state(Lucide::BookOpen, t.connect, None, cx))
                .into_any_element(),
            Some(_) if !supported => {
                placeholder(look::empty_state(Lucide::BookOpen, t.unsupported, None, cx))
                    .into_any_element()
            }
            Some(saved) if saved.is_empty() => placeholder(look::empty_state(
                Lucide::BookOpen,
                t.none,
                Some(t.none_hint.into()),
                cx,
            ))
            .into_any_element(),
            Some(saved) => {
                let rows: Vec<AnyElement> = saved
                    .iter()
                    .map(|(name, skill)| self.render_skill(name, skill, cx))
                    .collect();
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .children(rows)
                    .into_any_element()
            }
        };
        let agents = saved
            .filter(|_| connected)
            .map(|saved| self.render_agents(&saved, cx));
        v_flex()
            .w_full()
            .child(look::section_heading(t.title, t.help, Some(add), cx).pb_2())
            .children(error)
            .child(body)
            .children(agents)
    }
}

/// What a save came to, with why it failed in the server's words: the cause
/// of its `ServerSettingsError`, else its message. The Hooks section reads
/// its saves the same way.
pub(crate) fn outcome(
    answer: Result<Result<ServerSettings, RpcError>, oneshot::error::RecvError>,
) -> Result<(), String> {
    match answer {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(RpcError::Failed(error))) => Err(error["cause"]
            .as_str()
            .or_else(|| error["message"].as_str())
            .map_or_else(|| error.to_string(), str::to_owned)),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(RpcError::Interrupted.to_string()),
    }
}

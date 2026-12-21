//! The Skills settings section: the skills the user writes in tern
//! (`serverSettings.customSkills`), listed, added, edited and deleted, and
//! the skills each of the active server's agents finds. The settings page
//! shows it and puts its functions in a [`Host`]; the agents come from
//! [`ProvidersShown`].

mod form;
mod text;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_protocol::skills::CustomSkill;
use tern_providers::custom_skills::{listed, lists_per_folder, receives};
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

use crate::host::ProvidersShown;

pub use text::{Text, text};

/// What a change to the skills answers: the server's settings after it, or
/// why it failed. The sender dropped means the connection went away.
pub type Answer = oneshot::Receiver<Result<ServerSettings, RpcError>>;

/// What the section reads from the app and asks of it: the active server's
/// skills and the change that saves them.
pub trait Host {
    /// The skills written in tern on the active server, once it sent its
    /// settings.
    fn skills(&self, cx: &App) -> Option<BTreeMap<String, CustomSkill>>;
    /// Whether the active server keeps skills written in tern.
    fn supported(&self, cx: &App) -> bool;
    /// Whether the active server is connected, so it can take a change.
    fn connected(&self, cx: &App) -> bool;
    /// Sends `patch` of `serverSettings.customSkills` to the active server.
    /// `None` when there is none to send to.
    fn send(&self, patch: BTreeMap<String, Option<CustomSkill>>, cx: &App) -> Option<Answer>;
    /// Draws the section again whenever the settings change.
    fn observe(&self, cx: &mut Context<SkillsView>) -> Vec<Subscription>;
}

/// The active server's agents, once it listed them.
fn providers(cx: &App) -> Option<&[ServerProvider]> {
    cx.try_global::<ProvidersShown>()?
        .0
        .as_ref()?
        .providers
        .as_deref()
}

/// The Skills section, which the settings page shows.
pub struct SkillsView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    /// Skills with a change on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why the last change failed.
    error: Option<SharedString>,
    _observe: Vec<Subscription>,
}

impl SkillsView {
    pub fn new(app: Rc<dyn Host>, cx: &mut Context<Self>) -> Self {
        let mut observe = app.observe(cx);
        observe.push(cx.observe_global::<ProvidersShown>(|_, cx| cx.notify()));
        Self {
            app,
            busy: HashSet::new(),
            error: None,
            _observe: observe,
        }
    }

    /// Opens the form for a new skill, or to edit the one saved as `name`.
    fn open_form(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.app.skills(cx).unwrap_or_default();
        let app = self.app.clone();
        let form = cx.new(|cx| form::SkillForm::new(app, name, saved, window, cx));
        form::open(form, window, cx);
    }

    /// Sends `patch` for `name`, and shows why it failed if it does.
    fn change(
        &mut self,
        name: String,
        patch: BTreeMap<String, Option<CustomSkill>>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.app.send(patch, cx) else {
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
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (name, view, t) = (name.clone(), view.clone(), text(cx));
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
                    let _ = view.update(cx, |view, cx| view.change(name, patch, cx));
                    true
                })
        });
    }

    fn render_skill(&self, name: &str, skill: &CustomSkill, cx: &mut Context<Self>) -> AnyElement {
        let t = text(cx);
        let busy = self.busy.contains(name);
        let view = cx.weak_entity();
        let menu_name = name.to_owned();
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
                menu.item(PopupMenuItem::new(t.edit).icon(Lucide::Pencil).on_click(
                    move |_, window, cx| {
                        let name = edit_name.clone();
                        let _ =
                            edit_view.update(cx, |view, cx| view.open_form(Some(name), window, cx));
                    },
                ))
                .separator()
                .item(PopupMenuItem::new(t.delete).icon(Lucide::Trash).on_click(
                    move |_, window, cx| {
                        let name = delete_name.clone();
                        let _ = delete_view
                            .update(cx, |view, cx| view.confirm_delete(&name, window, cx));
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
                            .child(skill.description.clone()),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .self_start()
                    // A click on a control is not a click on the row.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(menu),
            )
            .into_any_element()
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
        v_flex()
            .w_full()
            .child(h_flex().w_full().justify_end().py_2().child(add))
            .children(error)
            .child(body)
            .children(saved.filter(|_| connected).map(|saved| agents(&saved, cx)))
    }
}

/// The skills each of the server's agents finds, and whether it gets the
/// ones written in tern, `saved`.
fn agents(saved: &BTreeMap<String, CustomSkill>, cx: &App) -> AnyElement {
    let t = text(cx);
    let theme = cx.theme();
    let rows: Vec<AnyElement> = match providers(cx) {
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
            .map(|provider| agent_row(provider, saved, cx))
            .collect(),
    };
    v_flex()
        .w_full()
        .pt_6()
        .gap_1()
        .child(div().text_sm().font_medium().child(t.agents_title))
        .child(
            div()
                .pb_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t.agents_help),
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

/// One agent: its name, whether it gets the skills written in tern, and the
/// names of the skills it has, those among them.
fn agent_row(
    provider: &ServerProvider,
    saved: &BTreeMap<String, CustomSkill>,
    cx: &App,
) -> AnyElement {
    let t = text(cx);
    let theme = cx.theme();
    let name = provider
        .display_name
        .clone()
        .unwrap_or_else(|| provider.instance_id.clone());
    let (status, color) = if !provider.enabled {
        (t.turned_off, theme.muted_foreground)
    } else if receives(provider) {
        (t.reaches, theme.success)
    } else {
        (t.does_not_reach, theme.muted_foreground)
    };
    let skills = listed(provider, saved);
    let count = if !skills.is_empty() {
        (t.skill_count)(skills.len())
    } else if lists_per_folder(provider) {
        t.per_folder.to_owned()
    } else {
        t.no_skills.to_owned()
    };
    h_flex()
        .w_full()
        .min_h(px(56.))
        .gap_3()
        .py_2p5()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().font_medium().truncate().child(name))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(count),
                        ),
                )
                .children((!skills.is_empty()).then(|| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .font_family(theme.mono_font_family.clone())
                        .line_clamp(3)
                        .child(skills.join(", "))
                })),
        )
        .child(
            div()
                .flex_none()
                .self_start()
                .text_xs()
                .text_color(color)
                .child(status),
        )
        .into_any_element()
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

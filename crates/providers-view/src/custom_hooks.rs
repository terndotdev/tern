//! The Hooks settings section: the hooks the user writes in tern
//! (`serverSettings.customHooks`), listed, added, edited and deleted, and the
//! hooks each of the active server's agents runs from its own files. The
//! settings page shows it and puts its functions in a [`Host`]; the agents
//! come from [`ProvidersShown`].

mod form;
mod text;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::hooks::CustomHook;
use tern_protocol::server::{ServerProvider, ServerSettings};
use tern_providers::custom_hooks::{Choice, choices, receives};
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

use crate::host::ProvidersShown;

pub use text::{Text, text};

/// What a change to the hooks answers: the server's settings after it, or
/// why it failed. The sender dropped means the connection went away.
pub type Answer = oneshot::Receiver<Result<ServerSettings, RpcError>>;

/// What the section reads from the app and asks of it: the active server's
/// hooks and the change that saves them.
pub trait Host {
    /// The hooks written in tern on the active server, once it sent its
    /// settings.
    fn hooks(&self, cx: &App) -> Option<BTreeMap<String, CustomHook>>;
    /// Whether the active server keeps hooks written in tern.
    fn supported(&self, cx: &App) -> bool;
    /// Whether the active server is connected, so it can take a change.
    fn connected(&self, cx: &App) -> bool;
    /// Sends `patch` of `serverSettings.customHooks` to the active server.
    /// `None` when there is none to send to.
    fn send(&self, patch: BTreeMap<String, Option<CustomHook>>, cx: &App) -> Option<Answer>;
    /// Draws the section again whenever the settings change.
    fn observe(&self, cx: &mut Context<HooksView>) -> Vec<Subscription>;
}

/// The active server's agents, once it listed them.
fn providers(cx: &App) -> Option<&[ServerProvider]> {
    cx.try_global::<ProvidersShown>()?
        .0
        .as_ref()?
        .providers
        .as_deref()
}

/// The agents the form offers.
fn offered(cx: &App) -> Vec<Choice> {
    choices(providers(cx).unwrap_or_default())
}

/// The Hooks section, which the settings page shows.
pub struct HooksView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    /// Hooks with a change on its way, whose controls wait for it.
    busy: HashSet<String>,
    /// Why the last change failed.
    error: Option<SharedString>,
    _observe: Vec<Subscription>,
}

impl HooksView {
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

    /// Opens the form for a new hook, or to edit the one saved as `id`.
    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.app.hooks(cx).unwrap_or_default();
        let app = self.app.clone();
        let choices = offered(cx);
        let form = cx.new(|cx| form::HookForm::new(app, id, saved, choices, window, cx));
        form::open(form, window, cx);
    }

    /// Sends `patch` for `id`, and shows why it failed if it does.
    fn change(
        &mut self,
        id: String,
        patch: BTreeMap<String, Option<CustomHook>>,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.app.send(patch, cx) else {
            return;
        };
        self.error = None;
        self.busy.insert(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = crate::custom_skills::outcome(answer.await);
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&id);
                if let Err(error) = result {
                    this.error = Some((text(cx).save_failed)(&error).into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (id, view, t) = (id.clone(), view.clone(), text(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.delete_title)
                .description(t.delete_body)
                .ok_text(t.delete)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let patch = BTreeMap::from([(id.clone(), None)]);
                    let id = id.clone();
                    // The settings page outlives its dialogs.
                    let _ = view.update(cx, |view, cx| view.change(id, patch, cx));
                    true
                })
        });
    }

    fn render_hook(
        &self,
        id: &str,
        hook: &CustomHook,
        choices: &[Choice],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let busy = self.busy.contains(id);
        let view = cx.weak_entity();
        let menu_id = id.to_owned();
        let menu = Button::new(SharedString::from(format!("hook-menu-{id}")))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(t.actions)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = text(cx);
                let (edit_view, edit_id) = (view.clone(), menu_id.clone());
                let (delete_view, delete_id) = (view.clone(), menu_id.clone());
                menu.item(PopupMenuItem::new(t.edit).icon(Lucide::Pencil).on_click(
                    move |_, window, cx| {
                        let id = edit_id.clone();
                        let _ =
                            edit_view.update(cx, |view, cx| view.open_form(Some(id), window, cx));
                    },
                ))
                .separator()
                .item(PopupMenuItem::new(t.delete).icon(Lucide::Trash).on_click(
                    move |_, window, cx| {
                        let id = delete_id.clone();
                        let _ =
                            delete_view.update(cx, |view, cx| view.confirm_delete(&id, window, cx));
                    },
                ))
            });
        let theme = cx.theme();
        // The tools it runs for, after a tool event's name.
        let tools = match (&hook.matcher, hook.event.takes_matcher()) {
            (Some(matcher), _) => Some(matcher.clone()),
            (None, true) => Some(t.every_tool.to_owned()),
            (None, false) => None,
        };
        let agents = if hook.agents.is_empty() {
            t.every_agent.to_owned()
        } else {
            hook.agents
                .iter()
                .map(|driver| {
                    choices
                        .iter()
                        .find(|choice| &choice.driver == driver)
                        .map_or_else(|| driver.clone(), |choice| choice.name.clone())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let edit_id = id.to_owned();
        h_flex()
            .id(SharedString::from(format!("hook-{id}")))
            .w_full()
            .min_h(px(64.))
            .gap_3()
            .py_2p5()
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_form(Some(edit_id.clone()), window, cx)
            }))
            .child(
                div()
                    .flex_none()
                    .self_start()
                    .pt_0p5()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Zap).size_4()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .font_medium()
                                    .child(t.event_name(hook.event)),
                            )
                            .children(tools.map(|tools| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(tools)
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(agents),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .font_family(theme.mono_font_family.clone())
                            .line_clamp(2)
                            .child(hook.command.clone()),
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

impl Render for HooksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let saved = self.app.hooks(cx);
        let connected = saved.is_some() && self.app.connected(cx);
        let supported = self.app.supported(cx);
        let add = Button::new("hook-add")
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
            None => {
                placeholder(look::empty_state(Lucide::Zap, t.connect, None, cx)).into_any_element()
            }
            Some(_) if !supported => {
                placeholder(look::empty_state(Lucide::Zap, t.unsupported, None, cx))
                    .into_any_element()
            }
            Some(saved) if saved.is_empty() => placeholder(look::empty_state(
                Lucide::Zap,
                t.none,
                Some(t.none_hint.into()),
                cx,
            ))
            .into_any_element(),
            Some(saved) => {
                let choices = offered(cx);
                let rows: Vec<AnyElement> = saved
                    .iter()
                    .map(|(id, hook)| self.render_hook(id, hook, &choices, cx))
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
            .children(connected.then(|| agents(cx)))
    }
}

/// The hooks each of the server's agents runs from its own files, and
/// whether it gets the ones written in tern.
fn agents(cx: &App) -> AnyElement {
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
            .map(|provider| agent_row(provider, cx))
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

/// One agent: its name, whether it gets the hooks written in tern, and the
/// hooks of its own, by event and command.
fn agent_row(provider: &ServerProvider, cx: &App) -> AnyElement {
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
    let count = if provider.hooks.is_empty() {
        t.no_hooks.to_owned()
    } else {
        (t.hook_count)(provider.hooks.len())
    };
    let own: Vec<AnyElement> = provider
        .hooks
        .iter()
        .map(|hook| {
            let when = match &hook.matcher {
                Some(matcher) => format!("{} ({matcher})", hook.event),
                None => hook.event.clone(),
            };
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .font_family(theme.mono_font_family.clone())
                .child(div().flex_none().child(when))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(hook.command.clone()),
                )
                .into_any_element()
        })
        .collect();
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
                    // The status shares the name's line, so it lines up with the
                    // name whether or not hooks follow under it.
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .text_sm()
                                .font_medium()
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(count),
                        )
                        .child(div().flex_1())
                        .child(div().flex_none().text_xs().text_color(color).child(status)),
                )
                .children(own),
        )
        .into_any_element()
}

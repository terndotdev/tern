//! The model-prices dialog and the connected servers it can write to.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Session;
use tern_core::RpcError;
use tern_protocol::server::{
    GET_SETTINGS, ServerSettings, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::usage::UsageModelPrices;
use tern_usage::price_table::{self, Row, RowError};

use crate::page::UsagePage;

mod table;
mod text;

use table::Fields;
use text::t;

/// A server's display label, address and specific live connection.
#[derive(Clone)]
pub struct Target {
    pub label: String,
    pub address: String,
    pub session: Session,
}

type OnTargetsChanged = Rc<dyn Fn(&mut App)>;

pub struct Host {
    /// Each connected server that advertised prices and mappings on this socket.
    pub targets: fn(&App) -> Vec<Target>,
    pub observe: fn(&mut App, OnTargetsChanged) -> Option<Subscription>,
}

impl Global for Host {}

fn targets(cx: &App) -> Vec<Target> {
    cx.try_global::<Host>()
        .map_or_else(Vec::new, |host| (host.targets)(cx))
}

pub(crate) fn menu_label(cx: &App) -> &'static str {
    t(cx).menu
}

pub(crate) fn server_menu_label(cx: &App) -> &'static str {
    t(cx).servers
}

pub(crate) fn set_price_label(cx: &App) -> &'static str {
    t(cx).set_price
}

pub(crate) fn open(
    page: WeakEntity<UsagePage>,
    model: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let content = cx.new(|cx| Editor::new(page, model, cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        let saving = content.read(cx).saving;
        tern_ui::surfaces::dialog(dialog, cx)
            .w(px(928.))
            .p_5()
            .close_button(false)
            .keyboard(!saving)
            .overlay_closable(!saving)
            .title(t(cx).title)
            .child(content.clone())
    });
}

#[derive(Clone, Copy)]
enum Problem {
    Read,
    Rejected,
    Unconfirmed,
}

struct Editor {
    page: WeakEntity<UsagePage>,
    seed: Option<String>,
    target: Option<Target>,
    saved: Option<UsageModelPrices>,
    baseline: Vec<Row>,
    rows: Vec<Fields>,
    next_row: usize,
    problem: Option<Problem>,
    show_validation: bool,
    saved_notice: bool,
    saving: bool,
    read_id: u64,
    _request: Option<Task<()>>,
    _targets_changed: Option<Subscription>,
}

impl Editor {
    fn new(page: WeakEntity<UsagePage>, seed: Option<String>, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let observe = cx.try_global::<Host>().map(|host| host.observe);
        let subscription = observe.and_then(|observe| {
            observe(
                cx,
                Rc::new(move |cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                }),
            )
        });
        Self {
            page,
            seed,
            target: None,
            saved: None,
            baseline: Vec::new(),
            rows: Vec::new(),
            next_row: 0,
            problem: None,
            show_validation: false,
            saved_notice: false,
            saving: false,
            read_id: 0,
            _request: None,
            _targets_changed: subscription,
        }
    }

    fn drafts(&self, cx: &App) -> Vec<Row> {
        self.rows.iter().map(|fields| fields.draft(cx)).collect()
    }

    fn dirty(&self, cx: &App) -> bool {
        self.drafts(cx) != self.baseline
    }

    fn current_target<'a>(&self, available: &'a [Target]) -> Option<&'a Target> {
        let target = self.target.as_ref()?;
        available
            .iter()
            .find(|entry| entry.session.same_connection(&target.session))
            .filter(|entry| entry.session.is_connected())
    }

    fn choose(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.dirty(cx) || !target.session.is_connected() {
            return;
        }
        self.clear();
        self.target = Some(target.clone());
        let session = target.session;
        let read_id = self.read_id;
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = session
                .call::<_, ServerSettings>(GET_SETTINGS, BTreeMap::<String, String>::new())
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if read_id != this.read_id || !this.on(&session) {
                    return;
                }
                match result {
                    Ok(settings) if session.is_connected() => {
                        this.replace(settings.usage_prices, true, window, cx);
                    }
                    Ok(_) | Err(_) => this.problem = Some(Problem::Read),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn clear(&mut self) {
        self.read_id += 1;
        self._request = None;
        self.target = None;
        self.saved = None;
        self.rows.clear();
        self.baseline.clear();
        self.problem = None;
        self.show_validation = false;
        self.saved_notice = false;
    }

    fn replace(
        &mut self,
        saved: UsageModelPrices,
        seed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows = price_table::rows(&saved);
        if let Some(model) = self.seed.as_ref().filter(|_| seed) {
            if let Some(index) = rows.iter().position(|row| row.model == *model) {
                let row = rows.remove(index);
                rows.insert(0, row);
            } else {
                rows.insert(0, Row::new(model));
            }
        }
        self.rows.clear();
        for row in &rows {
            self.push(row.clone(), window, cx);
        }
        self.saved = Some(saved);
        self.baseline = rows;
        self.problem = None;
        self.show_validation = false;
    }

    fn on(&self, session: &Session) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| target.session.same_connection(session))
    }

    fn push(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.rows.push(Fields::new(self.next_row, row, window, cx));
        self.next_row += 1;
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let available = targets(cx);
        let (Some(target), Some(saved)) = (self.current_target(&available), &self.saved) else {
            return;
        };
        let drafts = self.drafts(cx);
        if drafts == self.baseline {
            return;
        }
        let Ok(patch) = price_table::changes(saved, &drafts) else {
            self.show_validation = true;
            cx.notify();
            return;
        };
        if patch.usage_price_overrides.is_none() && patch.usage_model_aliases.is_none() {
            self.replace(saved.clone(), true, window, cx);
            cx.notify();
            return;
        }
        self.saving = true;
        self.saved_notice = false;
        self.problem = None;
        let input = UpdateSettingsInput::patch(SettingsPatch {
            usage_prices: patch,
            ..SettingsPatch::default()
        });
        let session = target.session.clone();
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = session
                .call::<_, ServerSettings>(UPDATE_SETTINGS, input)
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.on(&session) {
                    return;
                }
                this.saving = false;
                match result {
                    Ok(settings) => {
                        this.replace(settings.usage_prices, false, window, cx);
                        this.saved_notice = true;
                        let _ = this.page.update(cx, |page, cx| page.refresh(cx));
                    }
                    Err(RpcError::Failed(_)) => this.problem = Some(Problem::Rejected),
                    Err(_) => this.problem = Some(Problem::Unconfirmed),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn selector(&self, available: Vec<Target>, dirty: bool, cx: &Context<Self>) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let target = self.target.as_ref();
        let label = target.map_or(t.choose_server, |target| target.label.as_str());
        let dialog = cx.weak_entity();
        let choice = if self.saving || dirty {
            h_flex()
                .min_h(px(24.))
                .px_2()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .child(label.to_owned())
                .into_any_element()
        } else {
            Button::new("model-prices-target")
                .outline()
                .small()
                .max_w_full()
                .label(label.to_owned())
                .accessibility_label(format!("{} {label}", t.apply_to))
                .disabled(available.is_empty())
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    available.iter().cloned().fold(menu, |menu, target| {
                        let dialog = dialog.clone();
                        let label = target.label.clone();
                        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            let _ = dialog.update(cx, |editor, cx| {
                                editor.choose(target.clone(), window, cx);
                            });
                        }))
                    })
                })
                .into_any_element()
        };
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(div().font_medium().child(t.apply_to))
            .child(choice)
            .children(
                target
                    .filter(|target| target.address != target.label)
                    .map(|target| {
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(target.address.clone())
                    }),
            )
            .into_any_element()
    }

    fn message(
        &self,
        current: bool,
        any_available: bool,
        cx: &App,
    ) -> Option<(&'static str, bool)> {
        let t = t(cx);
        if let Some(problem) = self.problem {
            match problem {
                Problem::Read if !current => return Some((t.disconnected, true)),
                Problem::Read => return Some((t.read_failed, true)),
                Problem::Rejected => return Some((t.save_failed, true)),
                Problem::Unconfirmed => return Some((t.save_unconfirmed, true)),
            }
        }
        if self.target.is_some() && !current {
            Some((t.disconnected, true))
        } else if self.target.is_some() && self.saved.is_none() {
            Some((t.loading, false))
        } else if self.target.is_none() && !any_available {
            Some((t.no_servers, false))
        } else if self.saved_notice {
            Some((t.saved, false))
        } else {
            None
        }
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let drafts = self.drafts(cx);
        let dirty = drafts != self.baseline;
        let available = targets(cx);
        let current = self.current_target(&available).is_some();
        let message = self.message(current, !available.is_empty(), cx);
        let errors = if self.show_validation {
            self.errors(&drafts)
        } else {
            BTreeMap::new()
        };
        let discard = Button::new("model-prices-discard")
            .ghost()
            .small()
            .label(t.discard)
            .disabled(self.saving)
            .on_click(cx.listener(|editor, _, _, cx| {
                if !editor.saving {
                    editor.clear();
                    cx.notify();
                }
            }));
        let close = Button::new("model-prices-close")
            .outline()
            .small()
            .label(t.close)
            .disabled(self.saving)
            .on_click(|_, window, cx| window.close_dialog(cx));
        let save = Button::new("model-prices-save")
            .primary()
            .small()
            .label(t.save)
            .loading(self.saving)
            .disabled(!current || !dirty || self.saved.is_none())
            .on_click(cx.listener(|editor, _, window, cx| editor.save(window, cx)));
        v_flex()
            .gap_4()
            .min_w_0()
            .text_sm()
            .child(self.selector(available, dirty, cx))
            .when(self.saved.is_some(), |this| {
                this.child(self.table(&errors, window, cx)).child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t.hint),
                )
            })
            .when_some(message, |this, (message, error)| {
                this.child(
                    div()
                        .id("model-prices-status")
                        .role(if error { Role::Alert } else { Role::Status })
                        .aria_label(message)
                        .text_sm()
                        .text_color(if error {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(message),
                )
            })
            .child(
                h_flex()
                    .justify_end()
                    .flex_wrap()
                    .gap_2()
                    .when(dirty, |this| this.child(discard))
                    .child(close)
                    .child(save),
            )
    }
}

impl Editor {
    fn errors(&self, drafts: &[Row]) -> BTreeMap<usize, RowError> {
        let Some(saved) = &self.saved else {
            return BTreeMap::new();
        };
        price_table::changes(saved, drafts)
            .err()
            .unwrap_or_default()
    }
}

use super::*;
use gpui_kit::component::Sizable as _;
use tern_ui::look::SkeletonShape::{Card, Line};

/// The enclosing Settings page uses this to reset its detail scroll position.
pub struct AccountPageChanged;

impl EventEmitter<AccountPageChanged> for ProvidersView {}

pub(super) struct AccountNavigation {
    pub(super) service: Option<Service>,
    overview: [FocusHandle; 3],
    back: FocusHandle,
}

impl AccountNavigation {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            service: None,
            overview: Service::ALL.map(|_| cx.focus_handle()),
            back: cx.focus_handle(),
        }
    }
}

pub(super) fn status_text(status: Status, pt: &ProviderStrings) -> &'static str {
    match status {
        Status::Checking => pt.status_checking,
        Status::Disabled => pt.status_disabled,
        Status::NotInstalled => pt.status_not_installed,
        Status::SignedOut => pt.status_signed_out,
        Status::SignInUnchecked => pt.status_unchecked,
        Status::NeedsAttention => pt.status_attention,
        Status::Unavailable => pt.status_unavailable,
        Status::SignedIn => pt.status_signed_in,
        Status::Available => pt.status_available,
    }
}

pub(super) fn status_dot(tone: Tone, cx: &App) -> Div {
    let theme = cx.theme();
    let color = match tone {
        Tone::Ready => theme.success,
        Tone::Warning => theme.warning,
        Tone::Error => theme.danger,
        Tone::Neutral => theme.muted_foreground,
        Tone::Disabled => theme.muted_foreground.opacity(0.5),
    };
    div().flex_none().size(px(6.)).rounded_full().bg(color)
}

/// Moving between the list and a provider's page always moves focus, so Tab
/// and Escape carry on from the control that took the user there. Its ring
/// shows only while the keyboard is in use, as GPUI's `focus_visible` styles
/// do, so a pointer press leaves no ring behind on the control it focused.
fn focus_visible(window: &Window) -> bool {
    window.last_input_was_keyboard()
}

fn awaiting_providers(state: Option<&ProvidersState>) -> bool {
    state.is_some_and(|state| state.connected && state.providers.is_none())
}

fn account_count(
    service: Service,
    state: Option<&ProvidersState>,
    instances: &[settings::Instance],
    claude_count: usize,
) -> usize {
    if service == Service::Claude {
        return claude_count;
    }
    let Some((state, providers)) = state
        .filter(|state| state.connected)
        .and_then(|state| Some((state, state.providers.as_deref()?)))
    else {
        return 0;
    };
    instances
        .iter()
        .map(|instance| {
            let id = &instance.id;
            let provider = settings::provider(providers, id);
            // A separately added home still has an entry while it needs sign-in.
            // Saving Google's first instance also explicitly adds an account.
            let added = provider_accounts::is_added(service, id)
                || (service == Service::Google && state.saved.contains_key(id));
            if service == Service::Codex
                && provider.is_some()
                && let Some((_, accounts)) = registrations::saved(state, id)
            {
                // The registrations are the instance's accounts, including its active one.
                return accounts.len().max(usize::from(added));
            }
            usize::from(added || provider.and_then(account_usage::signed_in).is_some())
        })
        .sum()
}

fn disconnected(cx: &App) -> Div {
    v_flex().py_6().child(look::empty_state(
        Lucide::Bot,
        pt(cx).disconnected,
        None,
        cx,
    ))
}

fn provider_row_skeleton(cx: &App) -> Div {
    h_flex()
        .w_full()
        .h_16()
        .px_4()
        .gap_3()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(cx.theme().border)
        .child(look::skeleton(Card, cx).size_8().flex_none())
        .child(
            v_flex()
                .min_w_0()
                .gap_1p5()
                .child(look::skeleton(Line, cx).w_24().h_3p5())
                .child(look::skeleton(Line, cx).w_16().h_3()),
        )
}

fn provider_card_skeleton(cx: &App) -> Stateful<Div> {
    let border = cx.theme().border;
    v_flex()
        .id("provider-account-loading")
        .role(Role::ProgressIndicator)
        .aria_label(pt(cx).loading)
        .w_full()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(border)
        .child(
            h_flex()
                .h_16()
                .px_4()
                .gap_3()
                .child(look::skeleton(Card, cx).size_8())
                .child(look::skeleton(Line, cx).w(rems(7.)).h_3p5()),
        )
        .children([0.38, 0.51, 0.44].map(|width| {
            h_flex()
                .h_12()
                .px_4()
                .justify_between()
                .border_t_1()
                .border_color(border)
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
                .child(look::skeleton(Card, cx).w_16().h_5())
        }))
}

impl ProvidersView {
    pub fn account_page_open(&self) -> bool {
        self.navigation.service.is_some()
    }

    pub fn show_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_account_page(Service::Claude, window, cx);
    }

    pub fn reset_account_page(&mut self, cx: &mut Context<Self>) {
        if self.navigation.service.take().is_some() {
            cx.emit(AccountPageChanged);
            cx.notify();
        }
    }

    pub fn back_to_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(service) = self.navigation.service else {
            return false;
        };
        self.reset_account_page(cx);
        if service != Service::Claude && shown(cx).is_none_or(|state| state.providers.is_none()) {
            self.navigation.overview[slot(Service::Claude)].focus(window, cx);
        } else {
            self.navigation.overview[slot(service)].focus(window, cx);
        }
        true
    }

    fn open_account_page(&mut self, service: Service, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation.service = Some(service);
        self.navigation.back.focus(window, cx);
        cx.emit(AccountPageChanged);
        cx.notify();
    }

    pub(super) fn render_overview(
        &self,
        state: Option<&ProvidersState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let known = state.is_some_and(|state| state.providers.is_some());
        let pending = awaiting_providers(state);
        let services: &[Service] = if known || pending {
            &Service::ALL
        } else {
            &[Service::Claude]
        };
        v_flex()
            .w_full()
            .gap_3()
            .pt_2()
            .children((!known && !pending).then(|| disconnected(cx)))
            .children(services.iter().map(|&service| {
                match (pending, service) {
                    (true, Service::Codex) => provider_row_skeleton(cx)
                        .id("provider-list-loading")
                        .role(Role::ProgressIndicator)
                        .aria_label(pt(cx).loading)
                        .into_any_element(),
                    (true, Service::Google) => provider_row_skeleton(cx).into_any_element(),
                    _ => self.summary_row(service, state, window, cx),
                }
            }))
            .children(
                state
                    .filter(|state| known && state.connected && state.local)
                    .map(|state| local_acp::section(self, state, cx)),
            )
            .into_any_element()
    }

    fn summary_row(
        &self,
        service: Service,
        state: Option<&ProvidersState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pt = pt(cx);
        let theme = cx.theme();
        let providers = state.and_then(|state| state.providers.as_deref());
        let instances = state.map_or_else(Vec::new, |state| {
            provider_accounts::instances(service, providers.unwrap_or_default(), &state.saved)
        });
        let (status, tone) = match (state, providers, instances.first()) {
            (Some(state), Some(providers), Some(first)) => {
                let driver = driver_of(state, &first.id, service);
                let enabled = settings::is_enabled(state.saved.get(&first.id), &driver);
                let provider = settings::provider(providers, &first.id);
                (
                    status_text(settings::status(provider, enabled), pt),
                    settings::tone(provider, enabled),
                )
            }
            (_, Some(_), None) => (pt.google_not_added, Tone::Neutral),
            (Some(state), None, _) if state.connected => (pt.status_checking, Tone::Neutral),
            _ => (pt.status_disconnected, Tone::Neutral),
        };
        let claude_count = if service == Service::Claude {
            let shown = host::accounts_shown(cx);
            if shown.loading {
                0
            } else {
                shown.accounts.len()
            }
        } else {
            0
        };
        let count = account_count(service, state, &instances, claude_count);
        let count = (count > 0).then(|| (pt.accounts_count)(count));
        let mut label = format!("{}. {status}", (pt.account_page_title)(name(service)));
        if let Some(count) = &count {
            label.push_str(". ");
            label.push_str(count);
        }
        Button::new(SharedString::from(format!("accounts-{}", service.driver())))
            .ghost()
            .with_size(px(64.))
            .rounded(px(look::RADIUS_XL))
            .w_full()
            .min_h(px(60.))
            .px_4()
            .border_1()
            .border_color(theme.border)
            .accessibility_label(label)
            .track_focus(&self.navigation.overview[slot(service)])
            .focus_ring(focus_visible(window))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_account_page(service, window, cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .child(mark(service, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_semibold().child(name(service)))
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap_x_3()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .child(status_dot(tone, cx))
                                            .child(status),
                                    )
                                    .children(count),
                            ),
                    )
                    .child(
                        Icon::new(Lucide::ChevronRight)
                            .size_4()
                            .flex_none()
                            .text_color(theme.muted_foreground),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_account_page(
        &mut self,
        service: Service,
        state: Option<&ProvidersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pt = pt(cx);
        let header = h_flex()
            .gap_2()
            .child(
                look::icon_button(
                    "back-to-providers",
                    Lucide::ChevronLeft,
                    pt.back_to_providers,
                )
                .track_focus(&self.navigation.back)
                .focus_ring(focus_visible(window))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.back_to_overview(window, cx);
                })),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child((pt.account_page_title)(name(service))),
            );
        let cards = match state.and_then(|state| Some((state, state.providers.as_deref()?))) {
            Some((state, providers)) => {
                let instances = provider_accounts::instances(service, providers, &state.saved);
                if instances.is_empty() {
                    vec![self.google_to_add(state, cx)]
                } else {
                    let cards = order::cards(state, service, instances, cx);
                    let count = cards.len();
                    cards
                        .into_iter()
                        .map(|card| {
                            let reorder = provider_accounts::adds_instances(service)
                                .then(|| {
                                    order::Row::new(
                                        state,
                                        order::List::Instances(service),
                                        &card.instance.id,
                                        count,
                                        cx,
                                    )
                                })
                                .flatten();
                            self.card(service, card, reorder, state, window, cx)
                        })
                        .collect()
                }
            }
            None if service == Service::Claude => vec![self.accounts_card(cx)],
            None if awaiting_providers(state) => {
                vec![provider_card_skeleton(cx).into_any_element()]
            }
            None => vec![disconnected(cx).into_any_element()],
        };
        v_flex()
            .w_full()
            .gap_4()
            .pt_2()
            .child(header)
            .children(cards)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ProvidersState, awaiting_providers};

    #[test]
    fn provider_placeholders_wait_only_for_a_connected_servers_first_list() {
        assert!(!awaiting_providers(None));
        let mut state = ProvidersState::default();
        assert!(!awaiting_providers(Some(&state)));
        state.connected = true;
        assert!(awaiting_providers(Some(&state)));

        state.providers = Some(Vec::new());
        state.refreshing.insert("codex".into());
        assert!(!awaiting_providers(Some(&state)));
        state.connected = false;
        assert!(!awaiting_providers(Some(&state)));
    }
}

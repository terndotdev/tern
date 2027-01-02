use super::*;
use gpui_kit::component::Sizable as _;
use settings::local_acp as acp;
use tern_ui::look::SkeletonShape::{Card, Line};

/// The enclosing Settings page uses this to reset its detail scroll position.
pub struct AccountPageChanged;

impl EventEmitter<AccountPageChanged> for ProvidersView {}

/// What the user asks by the list and the pages. Whoever has the section says which page is
/// open from then on ([`ProvidersView::follow_page`]).
pub enum AccountPageAsk {
    Open(AccountPage),
    /// Goes back to the list from this one.
    Close(Unique),
}

impl EventEmitter<AccountPageAsk> for ProvidersView {}

pub(super) struct AccountNavigation {
    /// The page that is open, which is another one as it opens again.
    pub(super) page: Option<(Unique, AccountPage)>,
    local: HashMap<String, FocusHandle>,
    overview: [FocusHandle; 3],
    back: FocusHandle,
    /// The row that going back from a page gave the focus to, until the focus
    /// moves on. It shows no ring: the key that went back is no sign that the
    /// user moved to the row, and a ring would look like the row is still open.
    returned_to: Option<FocusHandle>,
}

/// The local agent that `page` is of, while the server on screen still has it.
fn local_entry<'a>(
    page: &AccountPage,
    state: Option<&'a ProvidersState>,
) -> Option<(&'a ProvidersState, &'a Value)> {
    let AccountPage::Local { id, origin } = page else {
        return None;
    };
    let state =
        state.filter(|s| s.local && s.connected && s.providers.is_some() && &s.origin == origin)?;
    let entry = state.saved.get(id).filter(|entry| acp::local(entry))?;
    Some((state, entry))
}

struct Summary {
    page: AccountPage,
    name: String,
    status: &'static str,
    tone: Tone,
    count: Option<String>,
}

impl AccountNavigation {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            page: None,
            local: HashMap::new(),
            overview: Service::ALL.map(|_| cx.focus_handle()),
            back: cx.focus_handle(),
            returned_to: None,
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
/// Going back with a key leaves none either ([`AccountNavigation::returned_to`]).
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
        self.navigation.page.is_some()
    }

    /// Shows the page that is open by now, or the list.
    pub fn follow_page(&mut self, page: Option<(Unique, AccountPage)>, cx: &mut Context<Self>) {
        if self.navigation.page != page {
            self.navigation.page = page;
            cx.emit(AccountPageChanged);
            cx.notify();
        }
    }

    /// Moves the focus to where a page goes back from, as one opens.
    pub fn focus_page(&self, window: &mut Window, cx: &mut App) {
        self.navigation.back.focus(window, cx);
    }

    /// Asks to go back to the list, where the row of the page has the focus.
    pub fn back_to_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((work, page)) = self.navigation.page.as_ref() else {
            return;
        };
        let state = self.content.read(cx).providers();
        let focus = match page {
            AccountPage::BuiltIn(service) if state.is_some_and(|s| s.providers.is_some()) => {
                &self.navigation.overview[slot(*service)]
            }
            AccountPage::Local { id, .. } if local_entry(page, state).is_some() => {
                &self.navigation.local[id]
            }
            _ => &self.navigation.overview[slot(Service::Claude)],
        };
        focus.focus(window, cx);
        cx.emit(AccountPageAsk::Close(*work));
        self.navigation.returned_to = Some(focus.clone());
    }

    fn open_account_page(
        &mut self,
        page: AccountPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_page(window, cx);
        cx.emit(AccountPageAsk::Open(page));
    }

    pub(super) fn render_navigation(
        &mut self,
        state: Option<&ProvidersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((_, page)) = &self.navigation.page {
            match page {
                AccountPage::BuiltIn(service) => {
                    return self.render_account_page(*service, state, window, cx);
                }
                AccountPage::Local { id, .. } => {
                    if let Some((state, entry)) = local_entry(page, state) {
                        return self.detail(
                            acp::label(entry).to_owned(),
                            [local_acp::agent(self, state, id, entry, cx)],
                            window,
                            cx,
                        );
                    }
                    // Removed agents and connections that have changed no longer have a detail page.
                    self.back_to_overview(window, cx);
                }
            }
        }
        // Coming back to the row later, as with Shift-Tab, shows its ring again.
        self.navigation
            .returned_to
            .take_if(|row| !row.is_focused(window));
        let known = state.is_some_and(|state| state.providers.is_some());
        let pending = awaiting_providers(state);
        let services: &[Service] = if known || pending {
            &Service::ALL
        } else {
            &[Service::Claude]
        };
        let local = state.filter(|state| known && state.connected && state.local);
        self.navigation
            .local
            .retain(|id, _| local.is_some_and(|s| s.saved.get(id).is_some_and(acp::local)));
        let mut agents = Vec::new();
        if let Some(state) = local {
            let ids = order::local_agents(state, cx);
            for id in &ids {
                let entry = &state.saved[id];
                let reorder = order::Row::new(state, order::List::LocalAgents, id, ids.len(), cx);
                self.navigation
                    .local
                    .entry(id.clone())
                    .or_insert_with(|| cx.focus_handle());
                let provider =
                    settings::provider(state.providers.as_deref().unwrap_or_default(), id);
                let enabled = acp::enabled(entry);
                let (status, tone) = local_acp::status(provider, enabled, cx);
                let count = provider
                    .filter(|p| enabled && p.installed && !p.models.is_empty())
                    .map(|p| (pt(cx).model_count)(p.models.len()));
                agents.push(self.overview_button(
                    Summary {
                        page: AccountPage::Local {
                            id: id.clone(),
                            origin: state.origin.clone(),
                        },
                        name: acp::label(entry).to_owned(),
                        status,
                        tone,
                        count,
                    },
                    reorder,
                    window,
                    cx,
                ));
            }
        }
        v_flex()
            .w_full()
            .gap_3()
            .child(look::section_heading(
                pt(cx).section,
                pt(cx).section_help,
                local.map(|state| local_acp::add_button(state, cx)),
                cx,
            ))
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
            .children(agents)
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
            let shown = self.content.read(cx).accounts();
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
        self.overview_button(
            Summary {
                page: AccountPage::BuiltIn(service),
                name: name(service).into(),
                status,
                tone,
                count,
            },
            None,
            window,
            cx,
        )
    }

    fn overview_button(
        &self,
        summary: Summary,
        reorder: Option<order::Row>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Summary {
            page,
            name,
            status,
            tone,
            count,
        } = summary;
        let handle = reorder
            .as_ref()
            .map(|row| row.handle(&name, cx).rounded(px(look::RADIUS_LG)));
        let theme = cx.theme();
        let (key, driver, focus, title) = match &page {
            AccountPage::BuiltIn(service) => (
                format!("accounts-{}", service.driver()),
                service.driver(),
                &self.navigation.overview[slot(*service)],
                (pt(cx).account_page_title)(&name),
            ),
            AccountPage::Local { id, .. } => (
                format!("local-agent-{id}"),
                "acpRegistry",
                &self.navigation.local[id],
                name.clone(),
            ),
        };
        let mut label = format!("{title}. {status}");
        if let Some(count) = &count {
            label.push_str(". ");
            label.push_str(count);
        }
        let button = Button::new(SharedString::from(key))
            .ghost()
            .with_size(px(64.))
            .rounded(px(look::RADIUS_XL))
            .min_h(px(60.))
            .pr_4()
            .when_else(
                reorder.is_some(),
                |button| button.flex_1().min_w_0().pl_0(),
                |button| button.w_full().pl_4().border_1().border_color(theme.border),
            )
            .accessibility_label(label)
            .track_focus(focus)
            .focus_ring(
                focus_visible(window) && self.navigation.returned_to.as_ref() != Some(focus),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_account_page(page.clone(), window, cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .child(driver_mark(driver, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_semibold().truncate().child(name))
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
            );
        // Keep the grip outside the button so moving a row never opens it.
        match reorder {
            Some(row) => {
                let element = h_flex()
                    .items_stretch()
                    .w_full()
                    .rounded(px(look::RADIUS_XL))
                    .border_1()
                    .border_color(theme.border)
                    .children(handle)
                    .child(button);
                row.target(element, self.drop_marker.as_ref(), cx)
                    .into_any_element()
            }
            None => button.into_any_element(),
        }
    }

    fn render_account_page(
        &mut self,
        service: Service,
        state: Option<&ProvidersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        self.detail(
            (pt(cx).account_page_title)(name(service)),
            cards,
            window,
            cx,
        )
    }

    fn detail(
        &self,
        title: String,
        cards: impl IntoIterator<Item = AnyElement>,
        window: &Window,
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
                    .min_w_0()
                    .truncate()
                    .child(title),
            );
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

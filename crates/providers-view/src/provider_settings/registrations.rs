//! A managed Codex instance's saved ChatGPT registrations, independent
//! of the sign-in menu and its limit on how many methods it offers.

use super::*;
use tern_protocol::provider_setup::{AuthSelectAccountInput, AuthState, SavedAccount};
use tern_protocol::usage_limits::CHATGPT_USAGE_URL;

pub(super) fn saved<'a>(
    state: &'a ProvidersState,
    instance: &str,
) -> Option<(&'a AuthState, &'a [SavedAccount])> {
    if settings::codex_mode(state.saved.get(instance)) != CodexMode::Managed {
        return None;
    }
    let auth = state.setup.get(instance)?.auth.as_ref()?;
    (auth.instance_id == instance).then_some((auth, auth.accounts.as_deref()?))
}

// The server appends the persistent connection label to distinguish
// registrations with the same email, even when both emails are masked.
pub(super) fn email(name: &str) -> Option<&str> {
    let address = name.rsplit_once(" · ").map_or(name, |(address, _)| address);
    address.contains('@').then_some(address)
}

fn display(name: &str) -> AnyElement {
    match email(name) {
        Some(address) => h_flex()
            .flex_wrap()
            .gap_1()
            .child(crate::email::masked_in_account_row(address))
            .child(name[address.len()..].trim().to_owned())
            .into_any_element(),
        None => div().child(name.to_owned()).into_any_element(),
    }
}

impl ProvidersView {
    pub(super) fn registrations(
        &self,
        state: &ProvidersState,
        server: AccountServer,
        instance: &str,
        accounts: &[SavedAccount],
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (success, warning) = (cx.theme().success, cx.theme().warning);
        let labels = pt(cx);
        let view = cx.weak_entity();
        let list = order::List::Registrations(instance.to_owned());
        let ordered = order::registration_rows(state, instance, accounts, cx);
        let rows = ordered
            .into_iter()
            .enumerate()
            .map(|(index, account)| {
                let row =
                    order::Row::new(state, list.clone(), &account.method_id, accounts.len(), cx);
                let masked =
                    settings::mask_email_in(&account.display_name, email(&account.display_name));
                let handle = row.as_ref().map(|row| row.handle(&masked, cx));
                let heading = super::accounts::account_heading(display(&account.display_name))
                    .children(account.active.then(|| {
                        super::accounts::account_badge(success, labels.active_registration)
                    }))
                    .children((!account.active && !account.can_select).then(|| {
                        super::accounts::account_badge(warning, labels.registration_needs_login)
                    }));
                let action = (!account.active && account.can_select).then(|| {
                    let server = server.clone();
                    let instance = instance.to_owned();
                    let account = account.clone();
                    let view = view.clone();
                    Button::new(SharedString::from(format!(
                        "select-chatgpt-{instance}-{index}"
                    )))
                    .small()
                    .outline()
                    .label(labels.use_registration)
                    .accessibility_label(format!("{}. {masked}", labels.use_registration))
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.busy.contains(&instance) {
                                return;
                            }
                            let input = AuthSelectAccountInput {
                                instance_id: instance.clone(),
                                method_id: account.method_id.clone(),
                            };
                            let answer =
                                server.send(AccountRequest::Select(input, account.clone()), cx);
                            view.follow_step(Some(server.clone()), instance.clone(), answer, cx);
                        });
                    })
                    .into_any_element()
                });
                let usage = Button::new(SharedString::from(format!(
                    "manage-chatgpt-usage-{instance}-{index}"
                )))
                .small()
                .outline()
                .icon(Lucide::ExternalLink)
                .label(labels.manage_registration_usage)
                .accessibility_label(format!(
                    "{}. {masked}. {}",
                    labels.manage_registration_usage, labels.registration_usage_help
                ))
                .tooltip(labels.registration_usage_help)
                .on_click(|_, _, cx| cx.open_url(CHATGPT_USAGE_URL));
                let content = super::accounts::account_row_content()
                    .gap_y_2()
                    .flex_wrap()
                    .child(div().flex_1().min_w(px(135.)).max_w_full().child(heading))
                    .child(
                        h_flex()
                            .gap_1()
                            .max_w_full()
                            .flex_wrap()
                            .children(action)
                            .child(usage),
                    );
                let element = super::saved_account_row(index, handle, content, cx);
                match row {
                    Some(row) => row
                        .target(element, self.drop_marker.as_ref(), cx)
                        .into_any_element(),
                    None => element.into_any_element(),
                }
            })
            .collect::<Vec<_>>();
        v_flex()
            .gap_2()
            .child(super::accounts::account_secondary(cx).child(labels.registration_usage_help))
            .child(
                super::saved_account_list(cx)
                    .id(SharedString::from(format!(
                        "chatgpt-registrations-{instance}"
                    )))
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }
}

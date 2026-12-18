//! A managed Codex instance's saved ChatGPT registrations, independent
//! of the sign-in menu and its limit on how many methods it offers.

use super::*;
use tern_protocol::provider_setup::{AuthSelectAccountInput, SavedAccount};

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
            .child(crate::email::masked(address))
            .child(name[address.len()..].trim().to_owned())
            .into_any_element(),
        None => div().child(name.to_owned()).into_any_element(),
    }
}

impl ProvidersView {
    pub(super) fn registrations(
        &self,
        server: AccountServer,
        instance: &str,
        accounts: &[SavedAccount],
        disabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let labels = pt(cx);
        let view = cx.weak_entity();
        let rows = accounts.iter().enumerate().map(|(index, account)| {
            let action = if account.active || !account.can_select {
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(if account.active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(if account.active {
                        labels.active_registration
                    } else {
                        labels.registration_needs_login
                    })
                    .into_any_element()
            } else {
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
            };
            h_flex()
                .w_full()
                .flex_none()
                .gap_2()
                .px_2()
                .py_1p5()
                .when(index > 0, |row| row.border_t_1().border_color(theme.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .whitespace_normal()
                        .child(display(&account.display_name)),
                )
                .child(div().flex_none().child(action))
        });
        v_flex()
            .id(SharedString::from(format!(
                "chatgpt-registrations-{instance}"
            )))
            .w_full()
            .max_h(px(220.))
            .overflow_y_scroll()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(theme.border)
            .children(rows)
            .into_any_element()
    }
}

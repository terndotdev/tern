//! Account details drawn from the instance snapshot already shown in Settings.

use super::*;
use tern_protocol::server::{AuthStatus, ProviderAuth};
use tern_protocol::usage_limits::{UnavailableReason, UsageLimits};
use tern_providers::usage_limits;

pub(super) fn signed_in(provider: &ServerProvider) -> Option<&ProviderAuth> {
    provider
        .auth
        .as_ref()
        .filter(|auth| auth.status == AuthStatus::Authenticated)
}

fn reading(service: Service, provider: &ServerProvider) -> Option<&UsageLimits> {
    let auth = signed_in(provider)?;
    let limits = provider.usage_limits.as_ref()?;
    if !provider.enabled
        || !provider.installed
        || limits.windows.is_empty()
        || limits.needs_usage_access == Some(true)
        || limits
            .unavailable
            .as_ref()
            .is_some_and(|reason| reason.reason == UnavailableReason::Unsupported)
    {
        return None;
    }
    match (service, auth.kind.as_deref()) {
        (Service::Codex, Some("chatgpt"))
            if limits.account_verified
                && auth
                    .email
                    .as_deref()
                    .is_some_and(|email| !email.trim().is_empty()) =>
        {
            Some(limits)
        }
        // Antigravity already removes readings when its per-instance account changes.
        (Service::Google, Some("oauth-personal" | "oauth-business")) => Some(limits),
        _ => None,
    }
}

fn usage_line(limits: &UsageLimits, cx: &App) -> Div {
    let locale = tern_ui::text::locale(cx);
    let windows = usage_limits::ordered(&limits.windows);
    let windows = windows
        .iter()
        .filter(|window| window.used_percent.is_finite())
        .map(|window| {
            format!(
                "{} {}%",
                usage_limits::label(window, locale),
                usage_limits::percent(window.used_percent),
            )
        })
        .collect::<Vec<_>>();
    accounts::account_secondary(cx).child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(div().whitespace_normal().child(windows.join(", ")))
            .children(
                usage_limits::checked_now(&limits.checked_at, locale)
                    .map(|checked| div().child(checked)),
            ),
    )
}

pub(super) fn instance_account(
    service: Service,
    provider: &ServerProvider,
    grip: Option<Stateful<Div>>,
    cx: &App,
) -> Option<AnyElement> {
    let auth = signed_in(provider)?;
    let google = provider_accounts::google_identity(provider);
    let email = google
        .as_ref()
        .and_then(|identity| identity.email)
        .or(auth.email.as_deref())
        .map(str::trim)
        .filter(|email| !email.is_empty());
    let name = email.map_or_else(
        || {
            div()
                .child(
                    auth.label
                        .clone()
                        .unwrap_or_else(|| pt(cx).signed_in.to_owned()),
                )
                .into_any_element()
        },
        crate::email::masked_in_account_row,
    );
    let plan = google.and_then(|identity| identity.plan);
    let is_default =
        service == Service::Codex && provider.instance_id == service.default_instance();
    let heading = accounts::account_heading(name)
        .children(
            is_default.then(|| accounts::account_badge(cx.theme().success, t(cx).accounts.in_use)),
        )
        .children(is_default.then(|| {
            accounts::account_badge(cx.theme().muted_foreground, t(cx).accounts.default_badge)
        }));
    let summary = v_flex()
        .flex_1()
        .min_w(px(140.))
        .max_w_full()
        .gap_0p5()
        .child(heading)
        .children(reading(service, provider).map(|limits| usage_line(limits, cx)))
        .children(plan.map(|plan| accounts::account_secondary(cx).child(plan.to_owned())));
    Some(
        saved_account_list(cx)
            .child(saved_account_row(
                0,
                grip,
                accounts::account_row_content().child(summary),
                cx,
            ))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn only_supported_account_readings_are_shown() {
        let provider = |kind: &str, verified: bool, used: u8| -> ServerProvider {
            serde_json::from_value(json!({
                "instanceId": kind, "driver": kind, "enabled": true, "installed": true,
                "status": "ready", "models": [],
                "auth": {"status":"authenticated","type":kind,"email":"fake@example.invalid"},
                "usageLimits": {
                    "accountVerified": verified, "checkedAt": "2026-12-23T00:00:00Z",
                    "windows": [{"id":"gemini","label":"Weekly · Gemini Pro","kind":"weekly","usedPercent":used}]
                }
            })).unwrap()
        };
        let codex = provider("chatgpt", true, 48);
        let unbound = provider("chatgpt", false, 99);
        let personal = provider("oauth-personal", false, 31);
        let work = provider("oauth-business", false, 62);
        let key = provider("gemini-api-key", false, 99);
        assert_eq!(
            reading(Service::Codex, &codex).unwrap().windows[0].used_percent,
            48.
        );
        assert!(reading(Service::Codex, &unbound).is_none());
        assert_eq!(
            reading(Service::Google, &personal).unwrap().windows[0].used_percent,
            31.
        );
        assert_eq!(
            reading(Service::Google, &work).unwrap().windows[0].used_percent,
            62.
        );
        assert!(reading(Service::Google, &key).is_none());
        let mut signed_out = work;
        signed_out.auth.as_mut().unwrap().status = AuthStatus::Unauthenticated;
        assert!(reading(Service::Google, &signed_out).is_none());
        let mut missing = personal;
        missing.usage_limits = None;
        assert!(reading(Service::Google, &missing).is_none());
    }
}

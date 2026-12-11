use std::collections::BTreeSet;

use gpui_kit::component::input::Input;
use tern_protocol::source_control::{GithubSettings, HostChoice};

use super::*;

impl SourceControlView {
    pub(super) fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let (git, gh) = self.discovered();
        let scanning = matches!(self.scan, Scan::Waiting);
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(heading(t.version_control))
                    .child(
                        button("source-control-rescan", t.scan)
                            .disabled(scanning)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(tool_row("Git", git, t, cx))
            .child(heading(t.providers))
            .child(tool_row("GitHub", gh, t, cx))
            .children(scanning.then(|| muted(t.scanning, cx)))
            .children(matches!(self.scan, Scan::Failed).then(|| muted(t.discovery_error, cx)))
    }

    pub(super) fn discovered(&self) -> (Option<&Tool>, Option<&Tool>) {
        let Scan::Ready(discovery) = &self.scan else {
            return (None, None);
        };
        (
            discovery
                .version_control_systems
                .iter()
                .find(|tool| tool.kind == "git"),
            discovery
                .source_control_providers
                .iter()
                .find(|tool| tool.kind == "github"),
        )
    }

    pub(super) fn hosts(
        &self,
        settings: &GithubSettings,
        gh: Option<&Tool>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = text(cx);
        let accounts = gh
            .and_then(|tool| tool.auth.as_ref())
            .map(|auth| auth.accounts.as_slice())
            .unwrap_or_default();
        let hosts: BTreeSet<_> = [PUBLIC, self.host.as_str()]
            .into_iter()
            .chain(settings.hosts.keys().map(String::as_str))
            .chain(settings.tokens.iter().map(String::as_str))
            .chain(accounts.iter().map(|account| account.host.as_str()))
            .collect();
        let host_options = hosts
            .into_iter()
            .map(|host| (host.to_owned(), host.into(), host == self.host))
            .collect();
        let host_picker = dropdown(
            "github-host-picker",
            self.host.clone(),
            host_options,
            false,
            cx,
            Self::select_host,
        );
        let HostChoice { enabled, account } =
            settings.hosts.get(&self.host).cloned().unwrap_or_default();
        let selected = account.clone().unwrap_or_else(|| t.account_default.into());
        let host_accounts = accounts
            .iter()
            .filter(|account| account.host == self.host)
            .collect::<Vec<_>>();
        let mut options = vec![(None, t.account_default.into(), account.is_none())];
        options.extend(host_accounts.iter().map(|login| {
            let status = if !login.authenticated {
                Some(t.account_failed)
            } else {
                login.active.then_some(t.account_current)
            };
            let label = status.map_or_else(
                || login.account.clone(),
                |status| format!("{} ({status})", login.account),
            );
            (
                Some(login.account.clone()),
                label,
                account.as_ref() == Some(&login.account),
            )
        }));
        let account_picker = dropdown(
            "github-account-picker",
            selected,
            options,
            self.saving || !enabled || (host_accounts.is_empty() && account.is_none()),
            cx,
            |this, account, window, cx| {
                this.change_host(
                    this.host.clone(),
                    json!({"account": account}),
                    false,
                    window,
                    cx,
                )
            },
        );
        let enabled_switch = Switch::new("github-host-enabled")
            .checked(enabled)
            .disabled(self.saving)
            .on_click(cx.listener(|this, checked, window, cx| {
                this.change_host(
                    this.host.clone(),
                    json!({"enabled": checked}),
                    false,
                    window,
                    cx,
                );
            }));
        v_flex()
            .gap_2()
            .child(heading(t.hosts))
            .child(super::super::row(
                t.host,
                Some(t.host_help),
                host_picker,
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Input::new(&self.new_host)
                            .w(px(224.))
                            .small()
                            .aria_label(t.add_host)
                            .disabled(self.saving),
                    )
                    .child(
                        button("github-host-add", t.add_host)
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.add_host(window, cx))),
                    ),
            )
            .child(super::super::row(
                t.use_host,
                Some(t.use_host_help),
                enabled_switch.into_any_element(),
                cx,
            ))
            .child(super::super::row(
                t.account,
                Some(if host_accounts.is_empty() {
                    t.cli_help
                } else {
                    t.account_help
                }),
                account_picker,
                cx,
            ))
            .child(self.token_row(settings.tokens.contains(&self.host), cx))
    }

    fn token_row(&self, saved: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = text(cx);
        let controls = h_flex()
            .gap_2()
            .child(
                Input::new(&self.token)
                    .w(px(145.))
                    .small()
                    .aria_label(t.token)
                    .disabled(self.saving),
            )
            .child(
                button("github-token-save", t.save)
                    .disabled(self.saving)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_token(false, window, cx)),
                    ),
            )
            .children(saved.then(|| {
                button("github-token-remove", t.remove)
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, window, cx| this.save_token(true, window, cx)))
            }));
        super::super::row(
            t.token,
            Some(if saved { t.token_saved } else { t.token_help }),
            controls.into_any_element(),
            cx,
        )
    }

    pub(super) fn app_row(
        &self,
        signed_in: bool,
        available: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = text(cx);
        let (help, action) = if signed_in {
            (
                t.app_signed_in,
                button("github-app-sign-out", t.app_sign_out)
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save(
                            github_patch("signIns", json!({PUBLIC: ""})),
                            None,
                            window,
                            cx,
                        );
                    }))
                    .into_any_element(),
            )
        } else if available {
            let starting = matches!(self.sign_in, SignIn::Starting);
            (
                if starting { t.app_starting } else { t.app_help },
                button("github-app-sign-in", t.app_sign_in)
                    .disabled(!matches!(self.sign_in, SignIn::Idle))
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
                    .into_any_element(),
            )
        } else {
            (t.app_setup, div().into_any_element())
        };
        let prompt = match &self.sign_in {
            SignIn::Waiting(code) | SignIn::Cancelling(code) if !signed_in => Some(code),
            _ => None,
        };
        v_flex()
            .child(super::super::row(t.app, Some(help), action, cx))
            .children(prompt.map(|code| {
                let copy = code.clone();
                v_flex().gap_2().py_2().child(muted(t.app_wait, cx)).child(
                    h_flex()
                        .gap_2()
                        .child(div().font_semibold().child(code.clone()))
                        .child(button("github-device-copy", t.copy_code).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            },
                        ))
                        .child(
                            button("github-device-open", t.app_open).on_click(|_, _, cx| {
                                cx.open_url("https://github.com/login/device")
                            }),
                        )
                        .child(
                            button("github-device-cancel", t.cancel)
                                .disabled(matches!(self.sign_in, SignIn::Cancelling(_)))
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_sign_in(cx))),
                        ),
                )
            }))
    }
}

fn tool_row(name: &'static str, tool: Option<&Tool>, t: &text::Text, cx: &App) -> AnyElement {
    let version = tool.and_then(|tool| tool.version.as_deref());
    let status = if let Some(tool) = tool {
        if tool.status == "missing" {
            t.missing
        } else {
            match tool.auth.as_ref().map(|auth| auth.status.as_str()) {
                Some("authenticated") => t.signed_in,
                Some("unauthenticated") => t.signed_out,
                Some(_) => t.unknown,
                None => t.available,
            }
        }
    } else {
        ""
    };
    super::super::row(
        name,
        None,
        h_flex()
            .gap_3()
            .children(version.map(|value| div().text_xs().child(value.to_owned())))
            .child(muted(status, cx))
            .into_any_element(),
        cx,
    )
}

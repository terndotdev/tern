//! An explicit creation on one live session. Never use a general settings
//! write as a fallback, even if the create reply was lost.
use super::*;
use tern_protocol::provider_setup::{
    CODEX_CREATE_SHADOW, CODEX_SHADOW_SUPPORT, CodexShadowSupport, CreateShadowInput, CreatedShadow,
};
use tern_protocol::server::{ProviderStatus, ProvidersPayload};
use tern_protocol::usage_limits::{REFRESH_PROVIDERS, RefreshProvidersInput};

#[derive(Default)]
pub(super) struct Flow {
    pub(super) supported: bool,
    pub(super) selected: bool,
    intent: Option<CreateShadowInput>,
    busy: bool,
    confirmed: bool,
    bound: bool,
    instance: Option<String>,
}

impl Flow {
    pub(super) fn started(&self) -> bool {
        self.intent.is_some()
    }

    fn request(&mut self, name: &str) -> Option<CreateShadowInput> {
        if !self.supported || !self.selected || self.busy || self.instance.is_some() {
            return None;
        }
        let name = name.trim();
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return None;
        }
        let request = self.intent.get_or_insert_with(|| CreateShadowInput {
            display_name: name.into(),
            idempotency_key: tern_core::command::new_id().0,
        });
        self.busy = true;
        Some(request.clone())
    }
}

pub(in crate::provider_settings) fn issued(id: &str) -> bool {
    id.strip_prefix("codex_shadow_").is_some_and(|suffix| {
        suffix.len() == 36
            && suffix.as_bytes()[14] == b'4'
            && matches!(suffix.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
            && suffix.bytes().enumerate().all(|(index, b)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_digit() || matches!(b, b'a'..=b'f')
                }
            })
    })
}

fn verified(payload: &ProvidersPayload, id: &str) -> bool {
    settings::provider(&payload.providers, id).is_some_and(|p| {
        p.driver.as_deref() == Some("codex")
            && p.enabled
            && p.installed
            && p.status == ProviderStatus::Ready
            && p.auth
                .as_ref()
                .is_some_and(|a| a.status == AuthStatus::Authenticated)
    })
}

impl AddAccount {
    pub(super) fn check_support(server: &AccountServer, cx: &mut Context<Self>) {
        let Some(session) = server.current(cx).and_then(|s| s.session.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if let Ok(CodexShadowSupport { supported: true }) = session
                .call(CODEX_SHADOW_SUPPORT, serde_json::json!({}))
                .await
            {
                let _ = this.update(cx, |this, cx| {
                    if this.server.current(cx).is_some() && matches!(this.stage, Stage::Name) {
                        this.shadow.supported = true;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn create_shadow(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(session) = self.server.current(cx).and_then(|s| s.session.clone()) else {
            return;
        };
        if self.shadow.busy || self.shadow.instance.is_some() {
            return;
        }
        let Some(request) = self.shadow.request(name) else {
            self.error = Some(pt(cx).shadow_name.into());
            cx.notify();
            return;
        };
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result: Result<CreatedShadow, _> = session.call(CODEX_CREATE_SHADOW, request).await;
            let _ = this.update(cx, |this, cx| {
                if this.server.current(cx).is_none() {
                    return;
                }
                this.shadow.busy = false;
                this.shadow.instance = result
                    .ok()
                    .map(|row| row.instance_id)
                    .filter(|id| issued(id));
                this.bind_shadow(cx);
                if this.shadow.instance.is_none() {
                    this.error = Some(pt(cx).shadow_failed.into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // The create reply and settings snapshot may arrive in either order.
    // Once the row appears, removal invalidates this dialog permanently.
    pub(super) fn bind_shadow(&mut self, cx: &App) {
        if !self.shadow.bound
            && self.shadow.instance.is_some()
            && let Some(row) = self.row(cx)
        {
            self.server = row;
            self.shadow.bound = true;
        }
    }

    fn row(&self, cx: &App) -> Option<AccountServer> {
        let state = self.server.current(cx)?;
        let id = self.shadow.instance.as_deref()?;
        let saved = state.saved.get(id)?;
        (saved["driver"] == "codex"
            && saved["config"]["setupMode"] == "shadow"
            && settings::provider(state.providers.as_deref()?, id)?
                .driver
                .as_deref()
                == Some("codex"))
        .then(|| AccountServer::new(state, Some(id)))
    }

    fn check_login(&mut self, server: AccountServer, cx: &mut Context<Self>) {
        let Some(session) = server.current(cx).and_then(|s| s.session.clone()) else {
            return;
        };
        let Some(id) = self.shadow.instance.clone() else {
            return;
        };
        if self.shadow.busy {
            return;
        }
        self.shadow.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let input = RefreshProvidersInput {
                omit_providers: false,
                ..RefreshProvidersInput::sign_in(id.clone())
            };
            let result: Result<ProvidersPayload, _> = session.call(REFRESH_PROVIDERS, input).await;
            let _ = this.update(cx, |this, cx| {
                this.shadow.busy = false;
                if server.current(cx).is_some() && result.is_ok_and(|answer| verified(&answer, &id))
                {
                    this.error = None;
                    this.server = server;
                    this.shadow.confirmed = true;
                } else {
                    this.error = Some(pt(cx).shadow_unverified.into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn shadow_choice(&self, cx: &Context<Self>) -> AnyElement {
        let pt = pt(cx);
        h_flex()
            .gap_2()
            .children(
                [(false, pt.codex_mode_managed), (true, pt.shadow_mode)].map(
                    |(selected, label)| {
                        Button::new(label)
                            .small()
                            .outline()
                            .selected(self.shadow.selected == selected)
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.shadow.started() && this.server.current(cx).is_some() {
                                    this.shadow.selected = selected;
                                    this.error = None;
                                    cx.notify();
                                }
                            }))
                    },
                ),
            )
            .into_any_element()
    }

    pub(super) fn shadow_footer(&self, form: &Entity<Self>, cx: &App) -> DialogFooter {
        let pt = pt(cx);
        let created = self.shadow.instance.is_some();
        let form = form.clone();
        let row = self.row(cx);
        let connected = self.server.current(cx).is_some();
        DialogFooter::new()
            .child(
                Button::new("shadow-close")
                    .outline()
                    .label(if !connected || self.shadow.confirmed {
                        t(cx).accounts.done
                    } else if created {
                        pt.finish_later
                    } else {
                        t(cx).cancel
                    })
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .when(connected && !self.shadow.confirmed, |footer| {
                footer.child(
                    Button::new("shadow-action")
                        .primary()
                        .label(if created {
                            pt.shadow_check
                        } else if self.shadow.busy {
                            pt.continue_label
                        } else {
                            pt.retry_install
                        })
                        .disabled(self.shadow.busy || (created && row.is_none()))
                        .on_click(move |_, window, cx| {
                            form.update(cx, |this, cx| {
                                if let Some(server) = row.clone() {
                                    this.check_login(server, cx)
                                } else if !created {
                                    this.create(window, cx)
                                }
                            });
                        }),
                )
            })
    }

    pub(super) fn shadow_progress(&self, cx: &App) -> AnyElement {
        let pt = pt(cx);
        let Some(state) = self.server.current(cx) else {
            return help_text(pt.shadow_expired, cx);
        };
        if self.shadow.confirmed {
            return div().text_sm().child(pt.signed_in).into_any_element();
        }
        v_flex()
            .gap_3()
            .when_some(self.shadow.instance.as_deref(), |this, id| {
                this.child(instructions(id, state.local, cx))
            })
            .when(self.shadow.busy, |this| {
                this.child(help_text(
                    if self.shadow.instance.is_some() {
                        pt.status_checking
                    } else {
                        pt.preparing_account
                    },
                    cx,
                ))
            })
            .when_some(self.error.clone(), |this, e| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(e))
            })
            .into_any_element()
    }
}

pub(in crate::provider_settings) fn instructions(id: &str, local: bool, cx: &App) -> AnyElement {
    let pt = pt(cx);
    let copy = id.to_owned();
    v_flex()
        .items_start()
        .gap_2()
        .text_xs()
        .whitespace_normal()
        .child(if local {
            pt.shadow_local
        } else {
            pt.shadow_remote
        })
        .child("tern-server codex-shadow-login --base-dir <absolute-dir> <instance-id>")
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(copy.clone()),
        )
        .child(
            Button::new(SharedString::from(format!("copy-{id}")))
                .small()
                .outline()
                .label(pt.shadow_copy)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Flow, ProvidersPayload, issued, verified};
    #[test]
    fn shadow_creation_is_opt_in_and_retries_only_the_original_intent() {
        let mut flow = Flow::default();
        assert!(flow.request("work").is_none());
        flow.supported = true;
        assert!(flow.request("work").is_none());
        flow.selected = true;
        assert!(flow.request("   ").is_none());
        assert!(flow.request(&"a".repeat(257)).is_none());
        let first = flow.request(" work ").unwrap();
        assert_eq!(first.display_name, "work");
        assert!(flow.request("work").is_none());
        flow.busy = false;
        assert_eq!(flow.request("changed").unwrap(), first);
        flow.busy = false;
        flow.instance = Some("created".into());
        assert!(flow.request("work").is_none());
    }
    #[test]
    fn shadow_login_requires_the_exact_ready_account() {
        let id = "codex_shadow_00000000-0000-4000-8000-000000000001";
        assert!(issued(id));
        assert!(!issued("codex_shadow_work"));
        assert!(!issued(&format!("{id}; echo")));
        let mut payload:ProvidersPayload=serde_json::from_value(serde_json::json!({"providers":[{"instanceId":id,"enabled":true,"installed":true,"driver":"codex","status":"ready","auth":{"status":"authenticated"},"models":[]}]})).unwrap();
        assert!(verified(&payload, id));
        assert!(!verified(&payload, "codex"));
        payload.providers[0].auth = None;
        assert!(!verified(&payload, id));
    }
}

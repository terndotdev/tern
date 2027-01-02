//! Messages to Claude Code that wait for the Claude Agent SDK, showing as
//! sent, while the user is asked to install it. Which wait, go or go back the
//! state knows; this asks, and gives a message back with the reason.

use std::cell::Cell;
use std::rc::Rc;

use super::*;
use crate::state::{ClaudeSetupChange, ClaudeSetupRequest, HeldBack, ToSend, Unsent};
use tern_backend::SetupCall;
use tern_core::Job;
use tern_protocol::provider_setup::SetupInput;
use tern_providers::provider_settings;
use tern_providers_view::provider_settings::{claude_sdk_install_alert, server_text};
use tern_providers_view::text::t as providers_text;

impl Workspace {
    /// Asks whether to install the SDK for `instance` of `server`, saying
    /// what it downloads, onto which computer and under whose terms.
    /// Installing keeps the messages waiting; declining gives them back.
    /// One question at a time covers every message waiting: the SDK is the
    /// server's, whichever Claude instance asks.
    fn ask_to_install_claude_sdk(
        &mut self,
        server: ServerKey,
        instance: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stage.modals.sdk_question.upgrade().is_some() {
            return;
        }
        let version = self
            .servers()
            .get(&server)
            .and_then(|state| state.provider_setup().get(&instance))
            .and_then(|setup| setup.install.as_ref())
            .and_then(|install| provider_settings::version_label(install.version.as_deref()));
        let name = (!local_server::is_loopback(server.origin())).then(|| {
            self.state
                .server_name(&server)
                .unwrap_or_else(|| server.origin().to_owned())
        });
        let answers = self.sending(
            |answer: ClaudeSetupChange| Input::ClaudeSetup(answer),
            |this, answer, _, cx| this.take(answer, cx),
            cx,
        );
        // Closing calls `on_close` after `on_ok` too, so it knows which.
        let accepted = Rc::new(Cell::new(false));
        // Lives as long as the dialog does, however it goes, so a dialog
        // closed without an answer does not keep the next message from
        // asking.
        let open = Rc::new(());
        self.stage.modals.sdk_question = Rc::downgrade(&open);
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let _open = &open;
            let (install, decline) = (answers.clone(), answers.clone());
            let (server, instance) = (server.clone(), instance.clone());
            let declined = server.clone();
            let (accepted, closed) = (accepted.clone(), accepted.clone());
            claude_sdk_install_alert(alert, version.as_deref(), name.as_deref(), cx)
                .on_ok(move |_, _, cx| {
                    accepted.set(true);
                    let (server, instance) = (server.clone(), instance.clone());
                    install.send(ClaudeSetupChange::InstallSdk { server, instance }, cx);
                    true
                })
                .on_close(move |_, _, cx| {
                    if !closed.get() {
                        decline.send(ClaudeSetupChange::DeclineSdk(declined.clone()), cx);
                    }
                })
        });
    }

    /// Has that question open once this update is over, which takes the window.
    pub(super) fn ask_for_claude_sdk(
        &mut self,
        server: ServerKey,
        instance: String,
        cx: &mut Context<Self>,
    ) {
        let ask = self.sending(
            |of| of,
            |this, (server, instance), window, cx| {
                this.ask_to_install_claude_sdk(server, instance, window, cx);
            },
            cx,
        );
        ask.send((server, instance), cx);
    }

    /// Has the backend of `server` take a message.
    pub(super) fn send_out(&mut self, server: ServerId, send: ToSend) {
        let Some(backend) = self.runs.backend(server) else {
            return;
        };
        match send {
            ToSend::Message {
                command,
                attachments,
                before,
            } => backend.dispatch_after(before, *command, attachments),
            ToSend::Launch {
                launch,
                attachments,
            } => backend.launch(*launch, attachments),
        }
    }

    /// Does what the state asks `server` for the setup of Claude Code.
    pub(super) fn ask_claude_setup(
        &mut self,
        server: ServerId,
        request: ClaudeSetupRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.runs.backend(server) else {
            return;
        };
        match request {
            ClaudeSetupRequest::Look => self.look_for_claude(server, cx),
            ClaudeSetupRequest::InstallSdk { instance } => {
                let Some(key) = self.state.key_of(server).cloned() else {
                    return;
                };
                let answer = backend.provider_setup(SetupCall::Install(SetupInput {
                    instance_id: instance,
                }));
                let refused = async move {
                    let reason = match answer.await {
                        // The messages wait for its install state.
                        Ok(Ok(())) => return None,
                        Ok(Err(reason)) => reason,
                        Err(_) => String::new(),
                    };
                    let refused = ClaudeSetupChange::SdkRefused {
                        server: key,
                        reason,
                    };
                    Some(Input::ClaudeSetup(refused))
                };
                self.run_job(Job(Box::pin(refused)), cx);
            }
        }
    }

    /// Gives messages that waited for the SDK back to their composers, with the reason.
    pub(super) fn held_back(&mut self, held: HeldBack, cx: &mut Context<Self>) {
        let HeldBack {
            server,
            messages,
            why,
        } = held;
        let pt = &providers_text(cx).providers;
        let reason: String = match why {
            Unsent::NoSdk => pt.claude_sdk_send_waits.into(),
            Unsent::SdkFailed(said) => server_text(&said, cx),
            Unsent::SdkRefused(reason) if reason.trim().is_empty() => pt.setup_failed.into(),
            Unsent::SdkRefused(reason) => reason,
            Unsent::Disconnected => t(cx).not_connected.into(),
        };
        for (message, thread) in messages {
            self.send_refused(&server, &message, &thread, reason.clone().into(), cx);
        }
    }
}

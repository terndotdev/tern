//! Messages to Claude Code that wait for the Claude Agent SDK, showing as
//! sent, while the user is asked to install it. Which wait, go or go back the
//! state knows ([`State::turn_sdk`](crate::state::State::turn_sdk)); this says
//! what a conversation sends, asks, and gives a message back with the reason.

use std::cell::Cell;
use std::rc::Rc;

use tern_core::Job;
use tern_protocol::command::{started_subagent_message, started_subagent_thread};

use super::threads;
use super::*;
use crate::state::{
    ClaudeSetupChange, ClaudeSetupRequest, HeldBack, HeldMessage, HeldSend, Unsent,
};
use tern_backend::SetupCall;
use tern_protocol::provider_setup::SetupInput;
use tern_providers::provider_settings::{self, TurnSdk};
use tern_providers_view::provider_settings::{claude_sdk_install_alert, server_text};
use tern_providers_view::text::t as providers_text;

impl Workspace {
    /// Holds `event`, a message with what goes `before` it, when it goes to a
    /// Claude instance of the active server that has no SDK, and asks to
    /// install it unless an install is under way. Returns whether it held it.
    pub(super) fn hold_for_claude_sdk(
        &mut self,
        event: &ThreadViewEvent,
        before: &[Command],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (instance, message, thread, send) = match event {
            ThreadViewEvent::Send(command, images) => {
                let Command::MessageDispatch {
                    thread_id,
                    message_id,
                    ..
                } = command
                else {
                    return false;
                };
                let instance = self
                    .current_settings(&Target::Thread(thread_id.clone()))
                    .and_then(|(model, _, _)| instance_of(&model));
                (
                    instance,
                    message_id.clone(),
                    thread_id.clone(),
                    HeldSend::Message {
                        command: Box::new(command.clone()),
                        attachments: images.clone(),
                        before: before.to_vec(),
                    },
                )
            }
            ThreadViewEvent::StartThread(text, images, thread, message) => {
                // One that cannot start goes on, to say why.
                let Ok(launch) = self.new_thread_launch(
                    text,
                    !images.is_empty(),
                    thread.clone(),
                    message.clone(),
                    cx,
                ) else {
                    return false;
                };
                (
                    instance_of(&launch.model_selection),
                    message.clone(),
                    thread.clone(),
                    HeldSend::Launch {
                        launch: Box::new(launch),
                        attachments: images.clone(),
                    },
                )
            }
            ThreadViewEvent::StartSubagent {
                parent,
                command,
                text,
            } => {
                // One that cannot start goes on, to say why.
                let start = self.state.subagent_start(parent, command.clone(), text);
                let Ok(start) = start else {
                    return false;
                };
                let Command::SubagentStart {
                    model_selection, ..
                } = &start
                else {
                    return false;
                };
                let instance = instance_of(model_selection);
                (
                    instance,
                    started_subagent_message(command),
                    started_subagent_thread(command),
                    HeldSend::Message {
                        command: Box::new(start),
                        attachments: Vec::new(),
                        before: Vec::new(),
                    },
                )
            }
            _ => return false,
        };
        let (Some(instance), Some(server)) = (instance, self.servers().active_key().cloned())
        else {
            return false;
        };
        let sdk = self.state.turn_sdk(&server, &instance);
        if sdk == TurnSdk::Ready {
            return false;
        }
        // A subagent waits as started, so its tab still turns into the
        // subagent's once it goes.
        if let ThreadViewEvent::StartSubagent {
            parent, command, ..
        } = event
        {
            let held = SubagentChange::Held {
                parent: parent.clone(),
                command: command.clone(),
            };
            self.take(Input::Subagents(held), cx);
        }
        let hold = ClaudeSetupChange::Hold {
            server: server.clone(),
            instance: instance.clone(),
            message: Box::new(HeldMessage {
                message,
                thread,
                send,
            }),
        };
        self.take(Input::ClaudeSetup(hold), cx);
        // One question at a time covers every message waiting: the SDK is
        // the server's, whichever Claude instance asks.
        if sdk == TurnSdk::Missing && self.stage.modals.sdk_question.upgrade().is_none() {
            self.ask_to_install_claude_sdk(server, instance, window, cx);
        }
        true
    }

    /// Asks whether to install the SDK for `instance` of `server`, saying
    /// what it downloads, onto which computer and under whose terms.
    /// Installing keeps the messages waiting; declining gives them back.
    fn ask_to_install_claude_sdk(
        &mut self,
        server: ServerKey,
        instance: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let version = self
            .servers()
            .get(&server)
            .and_then(|state| state.provider_setup().get(&instance))
            .and_then(|setup| setup.install.as_ref())
            .and_then(|install| provider_settings::version_label(install.version.as_deref()));
        let name = (!local_server::is_loopback(server.origin())).then(|| {
            self.server_name(&server)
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
            // As it would have gone.
            ClaudeSetupRequest::Send(HeldSend::Message {
                command,
                attachments,
                before,
            }) => backend.dispatch_after(before, *command, attachments),
            ClaudeSetupRequest::Send(HeldSend::Launch {
                launch,
                attachments,
            }) => threads::send_launch(backend, *launch, attachments),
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

/// The provider instance a model selection names.
fn instance_of(model: &ModelSelection) -> Option<String> {
    model.0.get("instanceId")?.as_str().map(str::to_owned)
}

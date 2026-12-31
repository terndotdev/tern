//! Messages to Claude Code that wait for the Claude Agent SDK, showing as
//! sent, while the user is asked to install it. Which wait, go or go back is
//! [`tern_providers::claude_sdk`]'s; this holds what a conversation sends,
//! asks, and sends it or gives it back with the reason.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_protocol::command::{LaunchThread, started_subagent_message, started_subagent_thread};

use super::threads;
use super::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::SetupInput;
use tern_providers::claude_sdk::Settled;
use tern_providers::provider_settings::{self, TurnSdk};
use tern_providers_view::provider_settings::{claude_sdk_install_alert, server_text};
use tern_providers_view::text::t as providers_text;

/// A message waiting for the SDK.
pub(super) struct Wait {
    message: MessageId,
    /// The thread it goes to, or starts.
    thread: ThreadId,
    send: Held,
}

/// What sending the message does once the SDK is there.
enum Held {
    /// A message to a thread, after the commands that go before it.
    Send(Box<Command>, Vec<Outgoing>, Vec<Command>),
    /// The first message of a new thread, with what it starts as it was
    /// when sent: its project, settings and worktree, so a draft opened
    /// elsewhere meanwhile does not take it.
    Launch(Box<LaunchThread>, Vec<Outgoing>),
}

impl Workspace {
    /// Holds `event`, a message, when it goes to a Claude instance of the
    /// active server that has no SDK, and asks to install it unless an
    /// install is under way. Returns whether it held it.
    pub(super) fn hold_for_claude_sdk(
        &mut self,
        event: &ThreadViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (instance, message, thread, send) = match event {
            ThreadViewEvent::Send(command, images, before) => {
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
                    Held::Send(Box::new(command.clone()), images.clone(), before.clone()),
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
                    Held::Launch(Box::new(launch), images.clone()),
                )
            }
            ThreadViewEvent::StartSubagent {
                parent,
                command,
                text,
            } => {
                // One that cannot start goes on, to say why.
                let Ok(start) = self.subagent_start(parent, command.clone(), text, cx) else {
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
                    Held::Send(Box::new(start), Vec::new(), Vec::new()),
                )
            }
            _ => return false,
        };
        let (Some(instance), Some(server)) = (instance, self.servers().active_key().cloned())
        else {
            return false;
        };
        let sdk = self.turn_sdk(&server, &instance);
        if sdk == TurnSdk::Ready {
            return false;
        }
        // A subagent waits as started, so its tab still turns into the
        // subagent's once it goes.
        if let ThreadViewEvent::StartSubagent {
            parent, command, ..
        } = event
        {
            self.note_starting_subagent(parent, command);
        }
        let wait = Wait {
            message,
            thread,
            send,
        };
        self.claude_sdk_waits
            .hold(server.clone(), instance.clone(), sdk, wait);
        // One question at a time covers every message waiting: the SDK is
        // the server's, whichever Claude instance asks.
        if sdk == TurnSdk::Missing && self.claude_sdk_asking.upgrade().is_none() {
            self.ask_to_install_claude_sdk(server, instance, window, cx);
        }
        true
    }

    /// Whether a turn on `instance` of `server` waits for the SDK.
    fn turn_sdk(&self, server: &ServerKey, instance: &str) -> TurnSdk {
        let Some(server) = self.servers().get(server) else {
            return TurnSdk::Ready;
        };
        let provider = server.config().and_then(|config| {
            config
                .providers
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let setup = self.runs.of(server).map(|run| &run.old.provider_setup);
        let install = setup
            .and_then(|setup| setup.get(instance))
            .and_then(|setup| setup.install.as_ref());
        provider.map_or(TurnSdk::Ready, |provider| {
            provider_settings::turn_sdk(provider, install)
        })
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
            .run(&server)
            .and_then(|run| run.old.provider_setup.get(&instance))
            .and_then(|setup| setup.install.as_ref())
            .and_then(|install| provider_settings::version_label(install.version.as_deref()));
        let name = (!local_server::is_loopback(server.origin())).then(|| {
            self.server_name(&server)
                .unwrap_or_else(|| server.origin().to_owned())
        });
        let workspace = cx.weak_entity();
        // Closing calls `on_close` after `on_ok` too, so it knows which.
        let accepted = std::rc::Rc::new(std::cell::Cell::new(false));
        // Lives as long as the dialog does, however it goes, so a dialog
        // closed without an answer does not keep the next message from
        // asking.
        let open = std::rc::Rc::new(());
        self.claude_sdk_asking = std::rc::Rc::downgrade(&open);
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let _open = &open;
            let (install, close) = (workspace.clone(), workspace.clone());
            let (server, instance) = (server.clone(), instance.clone());
            let closed_server = server.clone();
            let (accepted, closed) = (accepted.clone(), accepted.clone());
            claude_sdk_install_alert(alert, version.as_deref(), name.as_deref(), cx)
                .on_ok(move |_, _, cx| {
                    accepted.set(true);
                    let (server, instance) = (server.clone(), instance.clone());
                    let _ = install
                        .update(cx, |this, cx| this.install_claude_sdk(server, instance, cx));
                    true
                })
                .on_close(move |_, _, cx| {
                    if closed.get() {
                        return;
                    }
                    let server = closed_server.clone();
                    let _ = close.update(cx, |this, cx| {
                        let reason = providers_text(cx).providers.claude_sdk_send_waits;
                        this.drop_claude_sdk_waits(&server, reason.into(), cx)
                    });
                })
        });
    }

    /// Asks `server` to install the SDK for `instance`. The messages wait
    /// for its install state; one the server refuses gives them back.
    fn install_claude_sdk(&mut self, server: ServerKey, instance: String, cx: &mut Context<Self>) {
        let Some(backend) = self.run(&server).map(|run| run.backend.clone()) else {
            let reason = t(cx).not_connected.to_owned();
            self.drop_claude_sdk_waits(&server, reason, cx);
            return;
        };
        let answer = backend.provider_setup(SetupCall::Install(SetupInput {
            instance_id: instance.clone(),
        }));
        cx.spawn(async move |this, cx| {
            let refused = match answer.await {
                Ok(Ok(())) => return,
                Ok(Err(reason)) => reason,
                Err(_) => String::new(),
            };
            let _ = this.update(cx, |this, cx| {
                let reason = if refused.trim().is_empty() {
                    providers_text(cx).providers.setup_failed.to_owned()
                } else {
                    refused
                };
                this.drop_claude_sdk_waits(&server, reason, cx)
            });
        })
        .detach();
    }

    /// Sends or gives back the messages waiting for `instance` of `server`,
    /// now that its install state changed: installed, they go; failed,
    /// cancelled or gone unfinished, they go back with the reason.
    pub(super) fn settle_claude_sdk_waits(
        &mut self,
        server: &ServerKey,
        instance: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(install) = self
            .servers()
            .get(server)
            .and_then(|server| self.runs.of(server))
            .and_then(|run| run.old.provider_setup.get(instance))
            .and_then(|setup| setup.install.as_ref())
        else {
            return;
        };
        match self.claude_sdk_waits.settle(server, instance, install) {
            Settled::Waiting => {}
            Settled::Go(waits) => {
                for wait in waits {
                    self.send_after_claude_sdk(server, wait, cx);
                }
            }
            Settled::Back(waits, said) => {
                let reason = match said {
                    Some(said) => server_text(&said, cx),
                    None => providers_text(cx).providers.claude_sdk_send_waits.into(),
                };
                for wait in waits {
                    self.send_refused(
                        server,
                        &wait.message,
                        &wait.thread,
                        reason.clone().into(),
                        cx,
                    );
                }
            }
        }
    }

    /// Gives back every message waiting on `server`: the user declined the
    /// install, the server refused it, or the server is gone.
    pub(super) fn drop_claude_sdk_waits(
        &mut self,
        server: &ServerKey,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        for wait in self.claude_sdk_waits.take_server(server) {
            self.send_refused(
                server,
                &wait.message,
                &wait.thread,
                reason.clone().into(),
                cx,
            );
        }
    }

    /// Sends a message that waited for the SDK, as it would have gone.
    fn send_after_claude_sdk(&mut self, key: &ServerKey, wait: Wait, cx: &mut Context<Self>) {
        let Some(run) = self.run(key) else {
            let reason = t(cx).not_connected.to_owned();
            self.send_refused(key, &wait.message, &wait.thread, reason.into(), cx);
            return;
        };
        match wait.send {
            Held::Send(command, images, before) => {
                run.backend.dispatch_after(before, *command, images)
            }
            Held::Launch(launch, images) => threads::send_launch(&run.backend, *launch, images),
        }
    }
}

/// The provider instance a model selection names.
fn instance_of(model: &ModelSelection) -> Option<String> {
    model.0.get("instanceId")?.as_str().map(str::to_owned)
}

//! Messages to Claude Code that wait for the Claude Agent SDK. tern does
//! not ship the SDK, so a server may have none: a message to one of its
//! Claude instances then waits, showing as sent, while the user is asked to
//! install it. Once the server says it is installed the message goes; when
//! the user declines, or the install fails, it goes back to its composer
//! with the reason.

use tern_protocol::command::LaunchThread;

use super::threads;
use super::*;
use tern_backend::SetupCall;
use tern_protocol::provider_setup::{InstallPhase, SetupInput};
use tern_providers::provider_settings::{self, TurnSdk};
use tern_providers_view::provider_settings::claude_sdk_install_alert;
use tern_providers_view::text::t as providers_text;

/// A message waiting for the SDK of `instance` on `server`.
pub(super) struct Wait {
    server: ServerKey,
    instance: String,
    /// The conversation that sent it, which takes it back if it cannot go.
    view: WeakEntity<ThreadView>,
    message: MessageId,
    send: Held,
    /// Whether the server said an install was under way since it waited,
    /// so an idle state after it means the install went away unfinished,
    /// as when the server restarts.
    saw_install: bool,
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
    /// Holds `event`, a message from `view`, when it goes to a Claude
    /// instance of the active server that has no SDK, and asks to install
    /// it unless an install is under way. Returns whether it held it.
    pub(super) fn hold_for_claude_sdk(
        &mut self,
        view: &Entity<ThreadView>,
        event: &ThreadViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (instance, message, send) = match event {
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
                    tern_protocol::command::started_subagent_message(command),
                    Held::Send(Box::new(start), Vec::new(), Vec::new()),
                )
            }
            _ => return false,
        };
        let (Some(instance), Some(server)) = (instance, self.servers.active_key().cloned()) else {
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
        self.claude_sdk_waits.push(Wait {
            server: server.clone(),
            instance: instance.clone(),
            view: view.downgrade(),
            message,
            send,
            saw_install: sdk == TurnSdk::Installing,
        });
        // One question at a time covers every message waiting: the SDK is
        // the server's, whichever Claude instance asks.
        if sdk == TurnSdk::Missing && self.claude_sdk_asking.upgrade().is_none() {
            self.ask_to_install_claude_sdk(server, instance, window, cx);
        }
        true
    }

    /// Whether a turn on `instance` of `server` waits for the SDK.
    fn turn_sdk(&self, server: &ServerKey, instance: &str) -> TurnSdk {
        let Some(server) = self.servers.get(server) else {
            return TurnSdk::Ready;
        };
        let provider = server.config.as_ref().and_then(|config| {
            config
                .providers
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let install = server
            .provider_setup
            .get(instance)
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
            .servers
            .get(&server)
            .and_then(|state| state.provider_setup.get(&instance))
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
        let Some(backend) = self.servers.get(&server).map(|state| state.backend.clone()) else {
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
        if !self
            .claude_sdk_waits
            .iter()
            .any(|wait| &wait.server == server && wait.instance == instance)
        {
            return;
        }
        let Some(install) = self
            .servers
            .get(server)
            .and_then(|state| state.provider_setup.get(instance))
            .and_then(|setup| setup.install.clone())
        else {
            return;
        };
        if install.installed_version.is_some() {
            for wait in self.take_claude_sdk_waits(server, instance) {
                self.send_after_claude_sdk(wait, cx);
            }
        } else if install.phase.is_active() {
            for wait in &mut self.claude_sdk_waits {
                if &wait.server == server && wait.instance == instance {
                    wait.saw_install = true;
                }
            }
        } else if install.phase == InstallPhase::Idle {
            // Idle before an install starts is the question still open.
            let (gone, kept) = std::mem::take(&mut self.claude_sdk_waits)
                .into_iter()
                .partition(|wait| {
                    &wait.server == server && wait.instance == instance && wait.saw_install
                });
            self.claude_sdk_waits = kept;
            let reason = providers_text(cx).providers.claude_sdk_send_waits;
            for wait in gone {
                give_back(&wait, reason.into(), cx);
            }
        } else if matches!(
            install.phase,
            InstallPhase::Failed | InstallPhase::Cancelled
        ) {
            let pt = &providers_text(cx).providers;
            let reason = install
                .message
                .filter(|message| !message.trim().is_empty())
                .map_or_else(
                    || pt.claude_sdk_send_waits.to_owned(),
                    |message| tern_providers_view::provider_settings::server_text(&message, cx),
                );
            self.give_back_claude_sdk_waits(server, instance, reason, cx);
        }
    }

    /// Gives the messages waiting for `instance` of `server` back to their
    /// composers, with `reason`.
    fn give_back_claude_sdk_waits(
        &mut self,
        server: &ServerKey,
        instance: &str,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        for wait in self.take_claude_sdk_waits(server, instance) {
            give_back(&wait, reason.clone(), cx);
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
        let (gone, kept) = std::mem::take(&mut self.claude_sdk_waits)
            .into_iter()
            .partition(|wait| &wait.server == server);
        self.claude_sdk_waits = kept;
        for wait in gone {
            give_back(&wait, reason.clone(), cx);
        }
    }

    fn take_claude_sdk_waits(&mut self, server: &ServerKey, instance: &str) -> Vec<Wait> {
        let (taken, kept) = std::mem::take(&mut self.claude_sdk_waits)
            .into_iter()
            .partition(|wait| &wait.server == server && wait.instance == instance);
        self.claude_sdk_waits = kept;
        taken
    }

    /// Sends a message that waited for the SDK, as it would have gone.
    fn send_after_claude_sdk(&mut self, wait: Wait, cx: &mut Context<Self>) {
        match wait.send {
            Held::Send(command, images, before) => match self.servers.get(&wait.server) {
                Some(server) => server.backend.dispatch_after(before, *command, images),
                None => {
                    give_back_message(&wait.view, &wait.message, t(cx).not_connected.into(), cx)
                }
            },
            Held::Launch(launch, images) => match self.servers.get(&wait.server) {
                Some(server) => {
                    let backend = server.backend.clone();
                    threads::send_launch(&backend, *launch, images)
                }
                None => {
                    give_back_message(&wait.view, &wait.message, t(cx).not_connected.into(), cx)
                }
            },
        }
    }
}

/// The provider instance a model selection names.
fn instance_of(model: &ModelSelection) -> Option<String> {
    model.0.get("instanceId")?.as_str().map(str::to_owned)
}

fn give_back(wait: &Wait, reason: String, cx: &mut App) {
    give_back_message(&wait.view, &wait.message, reason, cx);
}

fn give_back_message(
    view: &WeakEntity<ThreadView>,
    message: &MessageId,
    reason: String,
    cx: &mut App,
) {
    let _ = view.update(cx, |view, cx| view.send_failed(message, reason, cx));
}

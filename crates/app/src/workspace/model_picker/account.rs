//! Confirm a change of Google profile or Codex home against the conversation the next message continues.

use super::*;
use std::rc::Rc;
use tern_protocol::ids::ProviderThreadId;
use tern_protocol::server::ProviderAuth;
use tern_protocol::thread::{ProviderThread, Run, RunStatus, ThreadProjection, TurnItemContent};

struct Text {
    title: &'static str,
    codex_title: &'static str,
    body: fn(&str) -> String,
    switch: &'static str,
    retry: &'static str,
}

const EN: Text = Text {
    codex_title: "Switch Codex accounts?",
    title: "Switch Google accounts?",
    body: |name| {
        format!(
            "Your next message will start a new session with {name}.\nThis thread keeps its history. The new session won’t receive it."
        )
    },
    switch: "Switch account",
    retry: "Couldn’t verify the conversation or account. Choose the model again.",
};

const KO: Text = Text {
    codex_title: "Codex 계정을 전환할까요?",
    title: "Google 계정을 전환할까요?",
    body: |name| {
        format!(
            "다음 메시지부터 ‘{name}’ 계정으로 새 세션을 시작해요.\n이전 대화는 이 스레드에 남고 새 세션에는 전달되지 않아요."
        )
    },
    switch: "계정 전환",
    retry: "대화나 계정을 확인할 수 없어요. 모델을 다시 선택하세요.",
};

// A scheduled fresh run is a side conversation. As in the server's
// conversation_provider_thread, use the first prompt even after a steering restart.
fn scheduled(p: &ThreadProjection, run: &Run) -> Option<bool> {
    if !run.fresh_context {
        return Some(false);
    }
    p.turn_items
        .iter()
        .filter_map(|item| {
            let TurnItemContent::UserMessage {
                message_id,
                scheduled_task_id,
                ..
            } = &item.content
            else {
                return None;
            };
            let same_run = item.run_id.as_ref() == Some(&run.id);
            (same_run || message_id == &run.user_message_id).then_some((
                !same_run,
                item.ordinal,
                scheduled_task_id.is_some(),
            ))
        })
        .min()
        .map(|(_, _, scheduled)| scheduled)
}

fn conversation(p: &ThreadProjection) -> Option<&ProviderThread> {
    let active = p.thread.active_provider_thread_id.as_ref()?;
    let current = p.provider_threads.iter().find(|t| &t.id == active)?;
    let started = |run: &&Run| {
        run.status != RunStatus::Queued
            && !(run.status == RunStatus::Cancelled
                && run.started_at.is_none()
                && run.restart_continuation_of_run_id.is_none())
    };
    // Bounded snapshots may omit old prompts. Only newer boundaries can
    // displace the active thread. Never guess when a relevant prompt is missing.
    let mut fresh: Vec<_> = p
        .runs
        .iter()
        .filter(started)
        .filter(|r| r.fresh_context)
        .collect();
    fresh.sort_unstable_by_key(|r| std::cmp::Reverse(r.ordinal));
    let mut boundary = 0;
    for run in fresh {
        if run.ordinal < current.first_run_ordinal.unwrap_or(0) {
            break;
        }
        if !scheduled(p, run)? {
            boundary = run.ordinal;
            break;
        }
    }
    let carries = |thread: &ProviderThread, boundary: u64| {
        let first = thread.first_run_ordinal.unwrap_or(0);
        if first < boundary {
            return Some(false);
        }
        if first == 0 {
            return Some(true);
        }
        Some(!scheduled(p, p.runs.iter().find(|r| r.ordinal == first)?)?)
    };
    if carries(current, boundary)? {
        return Some(current);
    }
    // The wire projection has no lastRunOrdinal. Walk the started runs
    // newest first and take the first eligible root.
    let mut runs: Vec<_> = p.runs.iter().filter(started).collect();
    runs.sort_unstable_by_key(|r| std::cmp::Reverse(r.ordinal));
    for run in runs {
        if run.ordinal < boundary {
            break;
        }
        if run.fresh_context && !scheduled(p, run)? {
            boundary = run.ordinal;
        }
        let Some(id) = &run.provider_thread_id else {
            continue;
        };
        let thread = p.provider_threads.iter().find(|t| &t.id == id)?;
        if thread.app_thread_id.as_ref() == Some(&p.thread.id) && carries(thread, boundary)? {
            return Some(thread);
        }
    }
    Some(current)
}

#[derive(PartialEq)]
struct Switch {
    server: ServerKey,
    thread: ThreadId,
    selection: ModelSelection,
    source: String,
    conversation: ProviderThreadId,
    revision: u64,
    auth: Option<ProviderAuth>,
    mode: Option<String>,
}

struct Pending {
    switch: Switch,
    choice: ModelChoice,
    backend: Backend,
    session: Option<tern_backend::Session>,
}

impl Pending {
    fn valid(&self, this: &Workspace, cx: &App) -> bool {
        this.servers.active().is_some_and(|s| s.backend.same_backend(&self.backend))
            // The recorder in workspace tests has no socket.
            && self.session.as_ref().map_or(cfg!(test), tern_backend::Session::is_connected)
            && matches!(this.account_switch(&self.switch.thread, &self.choice, cx), Ok(Some(current)) if current == self.switch)
    }
}

impl Workspace {
    // Ordinary Codex model changes do not need a loaded conversation. Check
    // the actual conversation too, since the selection may have changed
    // several times since the last message.
    pub(super) fn needs_account_check(
        &self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &App,
    ) -> bool {
        match choice.driver.as_deref() {
            Some("antigravity") => true,
            Some("codex") => {
                self.codex_home(&choice.instance_id)
                    || self
                        .current_settings(&Target::Thread(id.clone()))
                        .is_some_and(|(selection, _, _)| {
                            selection.0["instanceId"]
                                .as_str()
                                .is_some_and(|id| self.codex_home(id))
                        })
                    || self
                        .view_of(id, cx)
                        .read(cx)
                        .conversation_for(id)
                        .is_some_and(|p| {
                            p.provider_threads.iter().any(|t| {
                                t.provider_instance_id
                                    .as_deref()
                                    .is_some_and(|id| self.codex_home(id))
                            })
                        })
            }
            _ => false,
        }
    }

    fn codex_home(&self, id: &str) -> bool {
        self.servers
            .active()
            .and_then(|server| server.config.as_ref())
            .and_then(|config| config.settings.provider_instances.get(id))
            .is_some_and(|row| row["driver"] == "codex" && row["config"]["setupMode"] == "shadow")
    }

    // Err means the source or destination cannot be verified. A verified
    // choice that needs no confirmation returns Ok(None).
    fn account_switch(
        &self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &App,
    ) -> Result<Option<Switch>, ()> {
        // Only a thread a composer on screen sends to can be checked.
        let target = Target::Thread(id.clone());
        if ![Pane::Main, Pane::Beside]
            .into_iter()
            .any(|pane| self.settings_target_in(pane).as_ref() == Some(&target))
        {
            return Err(());
        }
        let (selection, _, _) = self.current_settings(&target).ok_or(())?;
        if selection.0["instanceId"].as_str() == Some(&choice.instance_id) {
            return Ok(None);
        }
        let p = self
            .view_of(id, cx)
            .read(cx)
            .conversation_for(id)
            .ok_or(())?;
        if p.thread.active_provider_thread_id.is_none() {
            return Ok(None);
        }
        let source = conversation(p).ok_or(())?;
        let instance = source
            .provider_instance_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        if instance == choice.instance_id {
            return Ok(None);
        }
        let provider = |id: &str| self.providers().iter().find(|p| p.instance_id == id);
        let driver = source
            .native_thread_ref
            .as_ref()
            .and_then(|r| r.get("driver")?.as_str())
            .or_else(|| provider(instance)?.driver.as_deref())
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        if choice.driver.as_deref() == Some("codex") {
            if driver != "codex"
                || !(self.codex_home(instance) || self.codex_home(&choice.instance_id))
            {
                return Ok(None);
            }
            if provider(instance).and_then(|p| p.driver.as_deref()) != Some(driver) {
                return Err(());
            }
        } else if driver != "antigravity" {
            return Ok(None);
        }
        let server = self.servers.active().ok_or(())?;
        let target = provider(&choice.instance_id).ok_or(())?;
        if server.status != ConnectionStatus::Connected
            || !self.models.contains(choice)
            || target.driver != choice.driver
            || !target.enabled
            || !target.installed
        {
            return Err(());
        }
        Ok(Some(Switch {
            server: self.servers.active_key().ok_or(())?.clone(),
            thread: id.clone(),
            selection,
            source: instance.to_owned(),
            conversation: source.id.clone(),
            revision: server.settings_revision.get(),
            auth: target.auth.clone(),
            mode: target.setup_mode.clone(),
        }))
    }

    pub(super) fn confirm_account_switch(
        &mut self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = tern_l10n::pick(self.locale, &EN, &KO);
        let switch = match self.account_switch(id, choice, cx) {
            Ok(None) => return false,
            Ok(Some(switch)) => switch,
            Err(()) => {
                self.notice = Some(text.retry.into());
                cx.notify();
                return true;
            }
        };
        let Some(backend) = self.backend().cloned() else {
            return true;
        };
        let pending = Rc::new(Pending {
            switch,
            choice: choice.clone(),
            session: backend.session(),
            backend,
        });
        let workspace = cx.weak_entity();
        let handle = self.window;
        cx.defer(move |cx| {
            let _ = handle.update(cx, move |_, window, cx| {
                // The picker popover otherwise paints over the alert. Its host
                // can still be borrowed while handling the original key or click.
                let ready = workspace.update(cx, |this, cx| {
                    if !pending.valid(this, cx) {
                        this.notice = Some(text.retry.into());
                        cx.notify();
                        return false;
                    }
                    this.set_model_picker_open(false, window, cx);
                    true
                });
                if !matches!(ready, Ok(true)) {
                    return;
                }
                window.open_alert_dialog(cx, move |alert, _, cx| {
                    let (workspace, pending) = (workspace.clone(), pending.clone());
                    tern_ui::surfaces::alert(alert, cx)
                        .title(if pending.choice.driver.as_deref() == Some("codex") {
                            text.codex_title
                        } else {
                            text.title
                        })
                        .description((text.body)(&pending.choice.provider))
                        .ok_text(text.switch)
                        .cancel_text(t(cx).cancel)
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                if pending.valid(this, cx) {
                                    this.apply_model_choice(
                                        Target::Thread(pending.switch.thread.clone()),
                                        &pending.choice,
                                        cx,
                                    );
                                } else {
                                    this.notice = Some(text.retry.into());
                                    cx.notify();
                                }
                            });
                            true
                        })
                });
            });
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::conversation;
    use serde_json::json;
    use tern_protocol::thread::ThreadProjection;

    #[test]
    fn scheduled_session_does_not_replace_the_last_conversation() {
        let mut p:ThreadProjection=serde_json::from_value(json!({
            "thread":{"id":"a","activeProviderThreadId":"side"},
            "providerThreads":[
                {"id":"old","appThreadId":"a","firstRunOrdinal":1},
                {"id":"main","appThreadId":"a","firstRunOrdinal":2},
                {"id":"side","appThreadId":"a","firstRunOrdinal":3}
            ],
            "runs":[
                {"id":"one","ordinal":1,"userMessageId":"a","status":"completed","providerThreadId":"old"},
                {"id":"two","ordinal":2,"userMessageId":"b","status":"completed","providerThreadId":"main","freshContext":true},
                {"id":"three","ordinal":3,"userMessageId":"steer","status":"completed","providerThreadId":"side","freshContext":true},
                {"id":"four","ordinal":4,"userMessageId":"d","status":"queued","providerThreadId":"old","freshContext":true}
            ],
            "turnItems":[
                {"id":"start","threadId":"a","runId":"two","ordinal":2,"status":"completed","type":"user_message","messageId":"b","inputIntent":"turn_start","text":"hello"},
                {"id":"task","threadId":"a","runId":"three","ordinal":3,"status":"completed","type":"user_message","messageId":"c","inputIntent":"turn_start","text":"task","scheduledTaskId":"task"},
                {"id":"later","threadId":"a","runId":"three","ordinal":4,"status":"completed","type":"user_message","messageId":"steer","inputIntent":"steer","text":"later"}
            ],
            "messages":[],"runtimeRequests":[],"attempts":[],"visibleTurnItems":[]
        })).unwrap();
        assert_eq!(conversation(&p).unwrap().id.0, "main");
        p.thread.active_provider_thread_id = Some(p.provider_threads[0].id.clone());
        assert_eq!(conversation(&p).unwrap().id.0, "main");
        p.turn_items.clear();
        assert!(conversation(&p).is_none());
    }
}

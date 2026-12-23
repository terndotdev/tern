//! Whether picking a model moves a thread to another Google account or Codex
//! home, whose session starts without the conversation the thread's next
//! message continues, so the picker asks first.

use serde_json::Value;
use tern_protocol::ids::ProviderThreadId;
use tern_protocol::server::{ProviderAuth, ServerConfig};
use tern_protocol::shell::ModelSelection;
use tern_protocol::thread::{ProviderThread, Run, RunStatus, ThreadProjection, TurnItemContent};

use crate::models::ModelChoice;

/// What a pick is checked against: the thread it changes and the server that
/// runs it, as they are now.
pub struct Pick<'a> {
    pub choice: &'a ModelChoice,
    /// The thread's model now.
    pub selection: Option<&'a ModelSelection>,
    /// The thread's conversation, once it is loaded.
    pub conversation: Option<&'a ThreadProjection>,
    /// What the thread's server sent of its providers and settings.
    pub config: Option<&'a ServerConfig>,
    /// The models that server offers.
    pub models: &'a [ModelChoice],
    pub connected: bool,
}

/// A change of account to confirm. The answer holds only while checking the
/// pick again gives an equal one.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    selection: ModelSelection,
    source: String,
    conversation: ProviderThreadId,
    auth: Option<ProviderAuth>,
    mode: Option<String>,
}

/// The conversation or the account to switch to cannot be verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unverified;

impl Pick<'_> {
    /// Whether [`Self::switch`] has to check this pick. Ordinary Codex model
    /// changes do not need a loaded conversation. The conversation counts
    /// too, since the selection may have changed several times since the last
    /// message.
    pub fn needs_check(&self) -> bool {
        match self.choice.driver.as_deref() {
            Some("antigravity") => true,
            Some("codex") => {
                self.codex_home(&self.choice.instance_id)
                    || self
                        .selection
                        .and_then(|selection| selection.0["instanceId"].as_str())
                        .is_some_and(|id| self.codex_home(id))
                    || self.conversation.is_some_and(|p| {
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
        self.config
            .and_then(|config| config.settings.provider_instances.get(id))
            .is_some_and(|row| row["driver"] == "codex" && row["config"]["setupMode"] == "shadow")
    }

    /// The change of account to confirm, or `None` for a verified pick that
    /// needs no confirmation.
    pub fn switch(&self) -> Result<Option<Switch>, Unverified> {
        let choice = self.choice;
        let selection = self.selection.ok_or(Unverified)?;
        if selection.0["instanceId"].as_str() == Some(&choice.instance_id) {
            return Ok(None);
        }
        let p = self.conversation.ok_or(Unverified)?;
        if p.thread.active_provider_thread_id.is_none() {
            return Ok(None);
        }
        let source = conversation(p).ok_or(Unverified)?;
        let instance = source
            .provider_instance_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(Unverified)?;
        if instance == choice.instance_id {
            return Ok(None);
        }
        let provider = |id: &str| {
            self.config?
                .providers
                .iter()
                .find(|provider| provider.instance_id == id)
        };
        let driver = source
            .native_thread_ref
            .as_ref()
            .and_then(|r| r.get("driver").and_then(Value::as_str))
            .or_else(|| provider(instance)?.driver.as_deref())
            .filter(|s| !s.is_empty())
            .ok_or(Unverified)?;
        if choice.driver.as_deref() == Some("codex") {
            if driver != "codex"
                || !(self.codex_home(instance) || self.codex_home(&choice.instance_id))
            {
                return Ok(None);
            }
            if provider(instance).and_then(|p| p.driver.as_deref()) != Some(driver) {
                return Err(Unverified);
            }
        } else if driver != "antigravity" {
            return Ok(None);
        }
        let target = provider(&choice.instance_id).ok_or(Unverified)?;
        if !self.connected
            || !self.models.contains(choice)
            || target.driver != choice.driver
            || !target.enabled
            || !target.installed
        {
            return Err(Unverified);
        }
        Ok(Some(Switch {
            selection: selection.clone(),
            source: instance.to_owned(),
            conversation: source.id.clone(),
            auth: target.auth.clone(),
            mode: target.setup_mode.clone(),
        }))
    }
}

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
    let mut runs: Vec<_> = p.runs.iter().filter(started).collect();
    runs.sort_unstable_by_key(|r| std::cmp::Reverse(r.ordinal));
    // A bounded snapshot leaves out the older runs of a long thread and the
    // prompts of some it keeps. The newest message still tells where the
    // conversation is, since the server sends every message there that does not
    // start afresh. This is whether it went to `thread`, after `ordinal`.
    let continued = |thread: &ProviderThread, ordinal: u64| {
        runs.iter()
            .find(|run| scheduled(p, run) != Some(true))
            .is_some_and(|run| {
                !run.fresh_context
                    && run.ordinal > ordinal
                    && run.provider_thread_id.as_ref() == Some(&thread.id)
            })
    };
    // Only newer boundaries can displace the active thread. Never guess when a
    // relevant prompt is missing: only a later message to the active thread
    // proves that the run moved no boundary past it.
    let mut boundary = 0;
    for run in runs.iter().filter(|r| r.fresh_context) {
        if run.ordinal < current.first_run_ordinal.unwrap_or(0) {
            break;
        }
        let side = scheduled(p, run).or_else(|| continued(current, run.ordinal).then_some(true))?;
        if !side {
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
        let run = p.runs.iter().find(|r| r.ordinal == first);
        match run.and_then(|run| scheduled(p, run)) {
            Some(scheduled) => Some(!scheduled),
            None => continued(thread, first).then_some(true),
        }
    };
    if carries(current, boundary)? {
        return Some(current);
    }
    // The wire projection has no lastRunOrdinal. Walk the started runs
    // newest first and take the first eligible root.
    for &run in &runs {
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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_protocol::server::ServerConfig;
    use tern_protocol::thread::ThreadProjection;

    use super::*;
    use crate::models::choices;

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
    /// A server with two Google accounts, Claude, Codex and a home of its own
    /// for another Codex account.
    fn config() -> ServerConfig {
        let providers = [
            ("home", "antigravity"),
            ("work", "antigravity"),
            ("claude", "claudeAgent"),
            ("codex", "codex"),
            ("managed", "codex"),
            ("shadow", "codex"),
        ]
        .map(|(id, driver)| {
            json!({
                "instanceId": id, "driver": driver, "enabled": true, "installed": true,
                "status": "ready", "models": [{ "slug": "m", "name": "Model" }],
            })
        });
        serde_json::from_value(json!({
            "providers": providers,
            "settings": { "providerInstances": {
                "shadow": { "driver": "codex", "config": { "setupMode": "shadow" } },
            } },
        }))
        .unwrap()
    }

    #[test]
    fn only_a_change_of_google_account_or_codex_home_is_confirmed() {
        let config = config();
        let models = choices(&config);
        // Picks `to` in a thread whose last message `ran` on one instance.
        let pick = |ran: &str, to: &str, connected: bool| {
            let projection: ThreadProjection = serde_json::from_value(json!({
                "thread": { "id": "a", "activeProviderThreadId": "main" },
                "providerThreads": [{
                    "id": "main", "appThreadId": "a", "providerInstanceId": ran,
                    "firstRunOrdinal": 1,
                }],
                "runs": [{
                    "id": "one", "ordinal": 1, "userMessageId": "m", "status": "completed",
                    "providerThreadId": "main",
                }],
                "messages": [], "runtimeRequests": [], "attempts": [], "turnItems": [],
                "visibleTurnItems": [],
            }))
            .unwrap();
            let selection = ModelSelection(json!({ "instanceId": ran, "model": "m" }));
            let pick = Pick {
                choice: models.iter().find(|model| model.instance_id == to).unwrap(),
                selection: Some(&selection),
                conversation: Some(&projection),
                config: Some(&config),
                models: &models,
                connected,
            };
            (
                pick.needs_check(),
                pick.switch().map(|switch| switch.is_some()),
            )
        };
        assert_eq!(pick("home", "work", true), (true, Ok(true)));
        assert_eq!(pick("home", "work", false), (true, Err(Unverified)));
        assert_eq!(pick("codex", "work", true), (true, Ok(false)));
        assert_eq!(pick("codex", "managed", true), (false, Ok(false)));
        assert_eq!(pick("codex", "shadow", true), (true, Ok(true)));
        assert_eq!(pick("shadow", "codex", true), (true, Ok(true)));
        assert_eq!(pick("home", "codex", true), (false, Ok(false)));
    }

    /// What a run in a bounded snapshot started with.
    #[derive(Clone, Copy, PartialEq)]
    enum Start {
        Message,
        /// A message that starts afresh, as one to another account does.
        Fresh,
        /// A scheduled task's session of its own.
        Scheduled,
        /// A fresh run whose prompt the snapshot left out.
        Unknown,
    }

    /// Picks `to` in a long thread whose snapshot holds only `runs`, oldest
    /// first: each one's ordinal, the instance it ran on and how it started.
    /// `threads` are the conversations with those instances, each with its
    /// first run, and the thread is on the last of them.
    fn pick_in_long_thread(
        threads: &[(&str, u64)],
        runs: &[(u64, &str, Start)],
        to: &str,
    ) -> Result<Option<String>, Unverified> {
        let config = config();
        let models = choices(&config);
        let active = threads.last().unwrap().0;
        let projection: ThreadProjection = serde_json::from_value(json!({
            "thread": { "id": "a", "activeProviderThreadId": active },
            "providerThreads": threads.iter().map(|(instance, first)| json!({
                "id": instance, "appThreadId": "a", "providerInstanceId": instance,
                "firstRunOrdinal": first,
            })).collect::<Vec<_>>(),
            "runs": runs.iter().map(|(ordinal, instance, start)| json!({
                "id": format!("run-{ordinal}"), "ordinal": ordinal,
                "userMessageId": format!("message-{ordinal}"), "status": "completed",
                "providerThreadId": instance, "freshContext": *start != Start::Message,
            })).collect::<Vec<_>>(),
            "turnItems": runs.iter().filter(|run| run.2 != Start::Unknown).map(
                |(ordinal, _, start)| json!({
                    "id": format!("item-{ordinal}"), "threadId": "a",
                    "runId": format!("run-{ordinal}"), "ordinal": ordinal, "status": "completed",
                    "type": "user_message", "messageId": format!("message-{ordinal}"),
                    "inputIntent": "turn_start", "text": "hello",
                    "scheduledTaskId": (*start == Start::Scheduled).then_some("task"),
                })
            ).collect::<Vec<_>>(),
            "messages": [], "runtimeRequests": [], "attempts": [], "visibleTurnItems": [],
        }))
        .unwrap();
        // The model of a thread can change several times between messages.
        let selection = ModelSelection(json!({ "instanceId": "codex", "model": "m" }));
        let switch = Pick {
            choice: models.iter().find(|model| model.instance_id == to).unwrap(),
            selection: Some(&selection),
            conversation: Some(&projection),
            config: Some(&config),
            models: &models,
            connected: true,
        }
        .switch()?;
        Ok(switch.map(|switch| switch.source))
    }

    #[test]
    fn a_long_thread_is_judged_by_the_newest_message_it_holds() {
        use Start::*;
        let asks = |source: &str| Ok(Some(source.to_owned()));
        let recent = |instance| [(129, instance, Message), (130, instance, Message)];
        // The first run of each conversation is older than the snapshot.
        let claude = recent("claude");
        assert_eq!(
            pick_in_long_thread(&[("claude", 1)], &claude, "home"),
            Ok(None)
        );
        let home = recent("home");
        assert_eq!(
            pick_in_long_thread(&[("home", 1)], &home, "work"),
            asks("home")
        );
        assert_eq!(pick_in_long_thread(&[("home", 1)], &home, "home"), Ok(None));
        // The thread went back to Claude after some turns with Google.
        let threads = [("home", 90), ("claude", 1)];
        let runs = [(120, "home", Message), (121, "claude", Message)];
        assert_eq!(pick_in_long_thread(&threads, &runs, "work"), Ok(None));
        // A scheduled task's own session does not hide the conversation.
        let threads = [("home", 1), ("claude", 130)];
        let runs = [(129, "home", Message), (130, "claude", Scheduled)];
        assert_eq!(pick_in_long_thread(&threads, &runs, "work"), asks("home"));
        // A fresh start with Google leaves the Claude conversation behind.
        let threads = [("home", 130), ("claude", 1)];
        let runs = [(129, "claude", Message), (130, "home", Fresh)];
        assert_eq!(pick_in_long_thread(&threads, &runs, "work"), asks("home"));
        // The oldest runs can lose their prompts to the snapshot's limit.
        for first in [1, 119] {
            let runs = [(119, "home", Unknown), (120, "home", Message)];
            assert_eq!(
                pick_in_long_thread(&[("home", first)], &runs, "work"),
                asks("home")
            );
        }
    }

    #[test]
    fn a_long_thread_with_an_unclear_conversation_cannot_be_verified() {
        use Start::*;
        // The newest message went to Google, or may have.
        for newest in [Message, Unknown] {
            assert_eq!(
                pick_in_long_thread(
                    &[("home", 120), ("claude", 1)],
                    &[(129, "claude", Message), (130, "home", newest)],
                    "work",
                ),
                Err(Unverified)
            );
        }
        // Only a scheduled task's session is left of the thread's own runs.
        assert_eq!(
            pick_in_long_thread(
                &[("home", 130), ("claude", 1)],
                &[(130, "home", Scheduled)],
                "work",
            ),
            Err(Unverified)
        );
    }

    #[test]
    fn a_thread_whose_conversation_is_not_loaded_cannot_be_verified() {
        let config = config();
        let models = choices(&config);
        let selection = ModelSelection(json!({ "instanceId": "home", "model": "m" }));
        let work = models
            .iter()
            .find(|model| model.instance_id == "work")
            .unwrap();
        let pick = Pick {
            choice: work,
            selection: Some(&selection),
            conversation: None,
            config: Some(&config),
            models: &models,
            connected: true,
        };
        assert_eq!(pick.switch(), Err(Unverified));
    }
}

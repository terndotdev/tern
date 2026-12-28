//! Triggers that start a run for an issue or a pull request on GitHub. Which ones do, and whom
//! the server trusts for that, is decided in [`tern_server_workflow_model::github`].
//!
//! - Such a trigger is a schedule with a [`Filter`]: its interval is how often GitHub is looked
//!   at. It counts what comes about from when a person turned it on or changed the filter.
//! - Only a definition that a person approved, and that names the input the text of the item goes
//!   in, starts so ([`Start::Github`]).
//! - Each item starts one run at most. The items that did are in the trigger's record
//!   ([`Watch::started`]), which is saved in the transaction that starts the run, so neither a
//!   restart nor two looks at once start one twice or lose it.
//! - Its runs never overlap either. Nothing is skipped for that: what comes up meanwhile waits
//!   until the run before it has ended.
//! - GitHub is asked in a loop of its own, so no other run waits for its answers.

use std::sync::Arc;

use jiff::Timestamp;
use serde_json::{Value, json};
use tern_server_workflow_model::github::{Filter, GitHub, Item, Look, Watch, look, same};

use super::{
    Configuration, LastRun, Skip, SkipReason, Trigger, TriggerError, blocked, list, read, save,
};
use crate::schedule::iso;
use crate::workflows::engine::{Engine, ParameterKind, Template};
use crate::workflows::store::{self, StoreError, WorkflowStore, cut};
use crate::workflows::{NewRun, Subject};

impl Trigger {
    /// Counts what comes about from `now` on. The items a run was started for stay known while it
    /// is the same repository's, `before` the change.
    pub(super) fn watch_from(&mut self, now: Timestamp, before: Option<&Filter>) {
        let filter = self.configuration.github.as_ref();
        let known = self.watch.take().filter(|_| {
            let repository = |filter: &Filter| filter.repository.clone();
            filter.map(repository) == before.map(repository)
        });
        let started = known.map(|watch| watch.started).unwrap_or_default();
        self.watch = filter.map(|_| Watch::from(now, started));
    }

    /// Records `why` GitHub started no run, once however often a look comes to it.
    fn notice(&mut self, due: Timestamp, why: Skip) {
        let same = |reason: SkipReason, detail: &str| (reason, detail) == (why.reason, &why.detail);
        self.skipped.retain(|kept| !same(kept.reason, &kept.detail));
        self.skip(due, why);
    }

    /// The run that starts for the `item`.
    fn run_for(&self, template: &Template, repository: &str, item: &Item) -> NewRun {
        let configuration = &self.configuration;
        let key = format!("{repository}#{}", item.number);
        let kind = if item.pull_request {
            "pull_request"
        } else {
            "issue"
        };
        NewRun {
            workflow: configuration.workflow.clone(),
            version: configuration.template_version,
            idempotency_key: format!("trigger:{}:{key}", self.id),
            title: configuration.title.clone(),
            input: template.about(configuration.input.clone(), &item.text(repository)),
            subject: Some(Subject {
                kind: kind.to_owned(),
                key,
                address: json!({ "repository": repository, "number": item.number }),
                title: item.name(),
                url: Some(item.url(repository)),
            }),
        }
    }
}

impl Template {
    /// The `input` of a run with the `text` of an item where its definition has GitHub fill it in.
    pub(super) fn about(&self, mut input: Value, text: &str) -> Value {
        let defined = self.defined.as_ref();
        let name = defined.and_then(|defined| defined.github.as_deref());
        for parameter in &self.parameters {
            if let ParameterKind::Text { limit } = parameter.kind
                && name == Some(&*parameter.name)
            {
                input[&*parameter.name] = json!(cut(text, limit));
            }
        }
        input
    }
}

impl WorkflowStore {
    /// The triggers that are due to look at GitHub. What one that cannot be read lacks is told by
    /// the sweep.
    fn github_triggers(&self) -> Result<Vec<Trigger>, StoreError> {
        let now = self.now();
        let triggers = self.snapshot(list)?.into_iter();
        let triggers = triggers.filter_map(|(_, trigger)| trigger.ok());
        let due = |trigger: &Trigger| trigger.watch.is_some() && trigger.due(now).is_some();
        Ok(triggers.filter(due).collect())
    }

    /// Starts the `run` for what the trigger `seen` found, or records why there is none, and saves
    /// how far it has read with it. Returns the run it started.
    fn trigger_looked(
        &self,
        seen: &Trigger,
        looked: Result<Look, Skip>,
        run: Option<NewRun>,
    ) -> Result<Option<String>, StoreError> {
        let (now, zone, at) = (self.now(), self.time_zone(), self.stamp());
        self.write(|transaction| {
            let Some(mut trigger) = read(transaction, &seen.id)? else {
                return Ok(None);
            };
            // A person changed it meanwhile, so this may not be what it waits for now.
            if (trigger.version, trigger.next_at) != (seen.version, seen.next_at) {
                return Ok(None);
            }
            let due = seen.next_at.unwrap_or(now);
            trigger.count_from(now, &zone);
            let mut started = None;
            match (looked, trigger.watch.take()) {
                (Ok(look), Some(mut watch)) => {
                    // The rest is looked at next, and not only an interval later.
                    if run.is_some() || (look.more && look.read_to > watch.read_to) {
                        trigger.next_at = Some(now);
                    }
                    for why in look.turned_away {
                        trigger.notice(due, Skip::new(SkipReason::Untrusted, why));
                    }
                    if let Some(unread) = look.unread {
                        trigger.next_at = trigger.next_at.max(unread.retry_at);
                        trigger.notice(due, Skip::new(SkipReason::Unread, unread.why));
                    }
                    watch.read_to = look.read_to;
                    watch.started.extend(look.found.map(|item| item.number));
                    trigger.watch = Some(watch);
                    // It is found again after the filter's repository was changed and changed back.
                    let deleted = run.as_ref().map(|run| {
                        store::was_deleted(transaction, &run.workflow, &run.idempotency_key)
                    });
                    let deleted = deleted.transpose()?.unwrap_or_default();
                    if let Some(run) = run.filter(|_| !deleted) {
                        let (run, new) = store::start_run(transaction, &run, &at)?;
                        started = new.then(|| run.summary.id.clone());
                        trigger.last_run = Some(LastRun {
                            run_id: run.summary.id,
                            due_at: iso(due),
                        });
                    }
                }
                (looked, watch) => {
                    trigger.watch = watch;
                    if let Err(why) = looked {
                        trigger.notice(due, why);
                    }
                }
            }
            save(transaction, &trigger)?;
            Ok(started)
        })
    }
}

impl Engine {
    /// Has the triggers look at `github`. Without one, none can be saved.
    pub fn follow_github(&self, github: Arc<dyn GitHub>) {
        // The first one stays.
        let _ = self.github.set(github);
    }

    /// Refuses an edit that makes a schedule of the trigger `id` when it looks at GitHub, or the
    /// other way around, as an app that does not know of the filter would.
    pub(in crate::workflows) async fn same_kind(
        &self,
        id: &str,
        looks: bool,
    ) -> Result<(), TriggerError> {
        let id = id.to_owned();
        let kept = self.store().blocking(move |store| store.trigger(&id));
        match kept.await? {
            Some(kept) if kept.configuration.github.is_some() != looks => {
                Err(TriggerError::OtherKind)
            }
            _ => Ok(()),
        }
    }

    /// The `filter` as the trigger keeps it, of the repository of its project.
    pub(super) async fn github_filter(
        &self,
        configuration: &Configuration,
        filter: Filter,
    ) -> Result<Filter, TriggerError> {
        let mut filter = filter.checked().map_err(TriggerError::Github)?;
        if configuration.at_time_of_day() {
            let why = "GitHub is looked at every so often. Pick an interval, and no time of day.";
            return Err(TriggerError::Github(why.to_owned()));
        }
        let project = configuration.subject.as_ref();
        let project = project.filter(|subject| subject.kind == "project");
        let own = match (self.github.get(), project) {
            (Some(github), Some(project)) => github.repository(&project.key).await,
            _ => None,
        };
        let own = own.ok_or_else(|| {
            TriggerError::Github(
                "tern found no repository on GitHub for the project. Pick a project whose Git \
                 remote is there."
                    .to_owned(),
            )
        })?;
        if !filter.repository.is_empty() && !same(&filter.repository, &own) {
            return Err(TriggerError::Github(format!(
                "The project's repository on GitHub is {own}, and the trigger is for {}. Save it \
                 again for the one the project has now.",
                filter.repository
            )));
        }
        filter.repository = own;
        Ok(filter)
    }

    /// Looks at GitHub for the triggers that are due to. One that fails keeps none of the others
    /// back. Nothing while workflows are off.
    pub async fn look_at_github(self: &Arc<Self>) -> Result<(), StoreError> {
        let Some(github) = self.github.get().filter(|_| self.enabled()) else {
            return Ok(());
        };
        let due = self.store().blocking(|store| store.github_triggers());
        for trigger in due.await? {
            let id = trigger.id.clone();
            match self.looked(&**github, trigger).await {
                Ok(Some(run_id)) => self.drive(run_id),
                Ok(None) => {}
                Err(error) => tracing::warn!(
                    trigger = id,
                    %error,
                    "a workflow's trigger could not look at GitHub; it tries again soon"
                ),
            }
        }
        Ok(())
    }

    async fn looked(
        &self,
        github: &dyn GitHub,
        trigger: Trigger,
    ) -> Result<Option<String>, StoreError> {
        let template = self.schedulable(&trigger.configuration).await;
        let refused = template.as_ref().err().map(ToString::to_string);
        let seen = trigger.clone();
        let held = self.store().blocking(move |store| {
            store.snapshot(|transaction| blocked(transaction, &seen, refused.as_deref()))
        });
        let (looked, run) = match (
            held.await?,
            template,
            &trigger.configuration.github,
            &trigger.watch,
        ) {
            (None, Ok(template), Some(filter), Some(watch)) => {
                let look = look(github, filter, watch, self.store().now()).await;
                let found = look.found.as_ref();
                let run = found.map(|item| trigger.run_for(&template, &filter.repository, item));
                (Ok(look), run)
            }
            (Some(why), ..) if why.reason != SkipReason::Overlap => (Err(why), None),
            // It looks again until the run before has ended.
            _ => return Ok(None),
        };
        // Turned off meanwhile, a run would only pause.
        if !self.enabled() {
            return Ok(None);
        }
        self.store()
            .blocking(move |store| store.trigger_looked(&trigger, looked, run))
            .await
    }
}

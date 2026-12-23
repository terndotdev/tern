//! What a run keeps of its worktrees: its references of the kind `worktree`, in upstream's table
//! for what a run touched.

use rusqlite::types::{FromSql, FromSqlResult, ValueRef};
use rusqlite::{Row, Transaction, params};
use serde_json::{Value, json};
use tern_server_vcs::worktrees::Owned;

use crate::workflows::WorktreeState;
use crate::workflows::engine::StepCall;
use crate::workflows::store::{Json, StoreError, WorkflowStore, running_attempt, unreadable};

const KIND: &str = "worktree";

/// A worktree a run made, or began to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Names it in its run: the plan's name for it and a number.
    pub key: String,
    /// The plan's name for it, which the steps of the workflow's branch that owns it share.
    pub name: String,
    pub project_id: String,
    /// The common Git folder of the repository it was made in.
    pub repository: String,
    pub path: String,
    pub branch: String,
    /// The base the step named, or `None` for what the project had checked out.
    pub base: Option<String>,
    /// What that was: a ref, and the commit it named when the worktree was recorded.
    pub base_ref: String,
    pub base_commit: String,
    pub state: WorktreeState,
    /// The steps that worked in it, in the order they first did.
    pub steps: Vec<String>,
}

impl Worktree {
    /// Whose it is, as its branch says in the repository's config.
    pub(super) fn owner(&self, run_id: &str) -> String {
        format!("workflow:{run_id}:{}", self.key)
    }

    pub(super) fn owned<'a>(&'a self, owner: &'a str) -> Owned<'a> {
        Owned {
            owner,
            repository: &self.repository,
            path: &self.path,
            branch: &self.branch,
            base_ref: &self.base_ref,
            base_commit: &self.base_commit,
        }
    }

    fn address(&self) -> String {
        json!({
            "name": self.name,
            "projectId": self.project_id,
            "repository": self.repository,
            "path": self.path,
            "branch": self.branch,
            "base": self.base,
            "baseRef": self.base_ref,
            "baseCommit": self.base_commit,
        })
        .to_string()
    }
}

impl FromSql for WorktreeState {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        Self::parse(text).ok_or_else(|| unreadable(format!("{text:?} is not a worktree's state")))
    }
}

/// The columns of [`Worktree::address`], checked.
struct Address(Value);

impl FromSql for Address {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let Json(value) = Json::column_result(value)?;
        let texts = [
            "name",
            "projectId",
            "repository",
            "path",
            "branch",
            "baseRef",
            "baseCommit",
        ];
        match texts.iter().find(|key| !value[**key].is_string()) {
            Some(key) => Err(unreadable(format!("a worktree's record lacks its {key}"))),
            None => Ok(Self(value)),
        }
    }
}

fn read_worktree(row: &Row<'_>) -> rusqlite::Result<Worktree> {
    let (Address(address), Json(steps)) = (row.get(1)?, row.get(3)?);
    let text = |key: &str| address[key].as_str().unwrap_or_default().to_owned();
    Ok(Worktree {
        key: row.get(0)?,
        name: text("name"),
        project_id: text("projectId"),
        repository: text("repository"),
        path: text("path"),
        branch: text("branch"),
        base: address["base"].as_str().map(str::to_owned),
        base_ref: text("baseRef"),
        base_commit: text("baseCommit"),
        state: row.get(2)?,
        steps: steps
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|step| step.as_str().map(str::to_owned))
            .collect(),
    })
}

/// The run's worktrees in the order they were begun.
pub(in crate::workflows) fn worktrees(
    transaction: &Transaction<'_>,
    run_id: &str,
) -> Result<Vec<Worktree>, StoreError> {
    Ok(transaction
        .prepare_cached(
            "SELECT key, address_json, state, steps_json FROM workflow_run_references \
             WHERE run_id = ?1 AND kind = ?2 ORDER BY noted_at, rowid",
        )?
        .query_map([run_id, KIND], read_worktree)?
        .collect::<Result<_, _>>()?)
}

impl WorkflowStore {
    /// The worktrees the run made, and what became of each, for a person reading the run.
    pub fn worktrees(&self, run_id: &str) -> Result<Vec<Worktree>, StoreError> {
        self.snapshot(|transaction| worktrees(transaction, run_id))
    }

    /// The worktree `name` the run has or began to make.
    pub(super) fn current_worktree(
        &self,
        run_id: &str,
        name: &str,
    ) -> Result<Option<Worktree>, StoreError> {
        Ok(self.worktrees(run_id)?.into_iter().find(|worktree| {
            worktree.name == name
                && matches!(worktree.state, WorktreeState::Making | WorktreeState::Kept)
        }))
    }

    /// Records a worktree before it is made, while the attempt that asks for it runs. It starts
    /// from the commit another of the run's worktrees started from when both have the same base.
    pub(super) fn plan_worktree(
        &self,
        call: &StepCall,
        mut worktree: Worktree,
    ) -> Result<Worktree, StoreError> {
        let at = self.stamp();
        self.write(|transaction| {
            running_attempt(transaction, &call.run_id, &call.step, call.attempt)?;
            let made = worktrees(transaction, &call.run_id)?;
            let same_base = made.iter().find(|made| {
                made.base == worktree.base
                    && made.project_id == worktree.project_id
                    && made.repository == worktree.repository
            });
            if let Some(same) = same_base {
                worktree.base_ref.clone_from(&same.base_ref);
                worktree.base_commit.clone_from(&same.base_commit);
            }
            let earlier = made.iter().filter(|made| made.name == worktree.name);
            worktree.key = format!("{}/{}", worktree.name, earlier.count() + 1);
            transaction
                .prepare_cached(
                    "INSERT INTO workflow_run_references \
                     (run_id, kind, key, address_json, title, state, steps_json, origin, noted_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'step', ?8)",
                )?
                .execute(params![
                    call.run_id,
                    KIND,
                    worktree.key,
                    worktree.address(),
                    worktree.branch,
                    worktree.state.as_str(),
                    json!(worktree.steps).to_string(),
                    at
                ])?;
            Ok(worktree)
        })
    }

    /// Records what became of a worktree, also in a run that has ended since. One of a run that
    /// was deleted is not recorded again.
    pub(super) fn save_worktree(
        &self,
        run_id: &str,
        worktree: &Worktree,
    ) -> Result<(), StoreError> {
        self.write(|transaction| {
            transaction
                .prepare_cached(
                    "UPDATE workflow_run_references \
                     SET address_json = ?4, title = ?5, state = ?6, steps_json = ?7 \
                     WHERE run_id = ?1 AND kind = ?2 AND key = ?3",
                )?
                .execute(params![
                    run_id,
                    KIND,
                    worktree.key,
                    worktree.address(),
                    worktree.branch,
                    worktree.state.as_str(),
                    json!(worktree.steps).to_string(),
                ])?;
            Ok(())
        })
    }
}

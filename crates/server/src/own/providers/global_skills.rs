//! Each provider's own global skills, which the Skills settings read and change
//! (`provider.skills.*`, tern's own). `tern_server_provider::global_skills` does it on disk, in
//! the folders the instance's driver names and never outside them. A change checks every instance
//! that reads the folder again, so their lists of skills show it.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_protocol::global_skills::{
    CREATE_GLOBAL_SKILL, CreateGlobalSkillInput, DELETE_GLOBAL_SKILL, GlobalSkillInput,
    GlobalSkillsError, GlobalSkillsProblem, LIST_GLOBAL_SKILLS, READ_GLOBAL_SKILL,
    UPDATE_GLOBAL_SKILL, UpdateGlobalSkillInput,
};
use tern_server_provider::global_skills;
use tern_server_providers::Registry;

use super::{Answer, Providers, invalid, skills};

enum Call {
    List,
    Read(GlobalSkillInput),
    Create(CreateGlobalSkillInput),
    Update(UpdateGlobalSkillInput),
    Delete(GlobalSkillInput),
}

impl Call {
    fn decode(method: &str, input: &Value) -> Option<Self> {
        let input = input.clone();
        match method {
            LIST_GLOBAL_SKILLS => Some(Self::List),
            READ_GLOBAL_SKILL => serde_json::from_value(input).ok().map(Self::Read),
            CREATE_GLOBAL_SKILL => serde_json::from_value(input).ok().map(Self::Create),
            UPDATE_GLOBAL_SKILL => serde_json::from_value(input).ok().map(Self::Update),
            DELETE_GLOBAL_SKILL => serde_json::from_value(input).ok().map(Self::Delete),
            _ => None,
        }
    }

    /// Does it in `folders`: the answer, and the folder it changed.
    fn run(self, folders: &[PathBuf]) -> Result<(Value, Option<PathBuf>), GlobalSkillsError> {
        let changed = match self {
            Self::List => None,
            Self::Read(input) => {
                let skill = global_skills::read(folders, &input.folder, &input.name)?;
                return Ok((json!(skill), None));
            }
            Self::Create(input) => Some(global_skills::create(folders, &input)?),
            Self::Update(input) => {
                global_skills::update(folders, &input)?;
                Some(input.folder.into())
            }
            Self::Delete(input) => {
                global_skills::delete(folders, &input.folder, &input.name)?;
                Some(input.folder.into())
            }
        };
        Ok((json!(global_skills::list(folders)), changed))
    }
}

fn failure(error: &GlobalSkillsError) -> Answer {
    let mut error = json!(error);
    error["_tag"] = json!("GlobalSkillsError");
    Answer::Exit(Err(error))
}

/// Answers `method` with `input`, whose `instanceId` reads.
pub(super) async fn call(
    providers: &Providers,
    registry: &Arc<Registry>,
    method: &str,
    input: &Value,
) -> Answer {
    let Some(call) = Call::decode(method, input) else {
        return invalid(method);
    };
    let id = input["instanceId"].as_str().unwrap_or_default();
    let folders = registry
        .instance(id)
        .map(|instance| instance.skill_folders())
        .unwrap_or_default();
    if folders.is_empty() {
        return failure(&GlobalSkillsError {
            reason: GlobalSkillsProblem::Unsupported,
            detail: "tern does not know this provider's global skills.".into(),
        });
    }
    let (registry, gate) = (registry.clone(), providers.global_skills.clone());
    // Detached, so a change is whole and its instances are checked even if the caller goes away.
    let done = tokio::spawn(async move {
        // One at a time: an update compares the file with the one it replaces.
        let turn = gate.lock_owned().await;
        let live = registry.live();
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let (answer, changed) = call.run(&folders)?;
            let mut readers = Vec::new();
            if let Some(changed) = changed {
                readers.extend(
                    live.into_iter()
                        .filter(|(_, _, instance)| {
                            global_skills::includes(&instance.skill_folders(), &changed)
                        })
                        .map(|(id, _, _)| id),
                );
            }
            Ok((answer, readers))
        })
        .await?;
        Ok(done.map(|(answer, readers)| {
            // A check may start the agent's CLI, which the answer does not wait for.
            tokio::spawn(async move { skills::check_again(&registry, readers).await });
            answer
        }))
    })
    .await
    .and_then(|done| done);
    match done {
        Ok(Ok(answer)) => Answer::Exit(Ok(answer)),
        Ok(Err(error)) => failure(&error),
        Err(error) => {
            tracing::warn!(%error, method, "a global skills call stopped");
            failure(&GlobalSkillsError {
                reason: GlobalSkillsProblem::Failed,
                detail: "The server stopped while it worked on the skills.".into(),
            })
        }
    }
}

//! The global skills an agent keeps in its own folders (`tern_protocol::global_skills`), as the
//! Skills settings add to them and change them: what is checked before the server is asked, and
//! why it refused.

use std::collections::BTreeMap;

use tern_core::RpcError;
use tern_protocol::global_skills::{
    CreateGlobalSkillInput, GlobalSkills, GlobalSkillsError, GlobalSkillsProblem, MAX_BYTES,
};
use tern_protocol::server::ServerProvider;
use tern_protocol::skills::CustomSkill;

use crate::custom_skills::{Draft, Problem, receives};

/// Whether the server reads and changes `provider`'s own global skills, as its snapshot says.
pub fn manages(provider: &ServerProvider) -> bool {
    provider.manages_global_skills == Some(true)
}

impl Draft {
    /// The call that makes the draft a global skill of `provider`, whose global skills are `own`.
    /// `saved` are the skills written in tern, which the agent would find beside its own when it
    /// receives them.
    pub fn global(
        &self,
        provider: &ServerProvider,
        own: &GlobalSkills,
        saved: &BTreeMap<String, CustomSkill>,
    ) -> Result<CreateGlobalSkillInput, Problem> {
        let name = self.checked_name()?;
        if own
            .folders
            .iter()
            .any(|folder| folder.skills.iter().any(|skill| skill.name == name))
        {
            return Err(Problem::NameTaken);
        }
        if receives(provider) && saved.contains_key(name) {
            return Err(Problem::NameInTern);
        }
        let skill = self.checked_text()?;
        Ok(CreateGlobalSkillInput {
            instance_id: provider.instance_id.clone(),
            name: name.to_owned(),
            description: skill.description,
            instructions: skill.instructions,
        })
    }
}

/// What keeps an edited `SKILL.md` from being saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileProblem {
    Empty,
    TooLong,
}

/// Checks a whole `SKILL.md` as the server does before it writes one.
pub fn check_file(contents: &str) -> Result<(), FileProblem> {
    if contents.trim().is_empty() {
        Err(FileProblem::Empty)
    } else if contents.len() > MAX_BYTES {
        Err(FileProblem::TooLong)
    } else {
        Ok(())
    }
}

/// Why the server did not list, read or change a global skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// For a reason the window has words for.
    Problem(GlobalSkillsProblem),
    /// This connection may not manage the agents.
    NotAllowed,
    /// For another reason, in the server's words.
    Other(String),
}

impl From<RpcError> for Refusal {
    fn from(error: RpcError) -> Self {
        let RpcError::Failed(failed) = &error else {
            return Self::Other(error.to_string());
        };
        match failed["_tag"].as_str() {
            Some("EnvironmentAuthorizationError") => Self::NotAllowed,
            Some("GlobalSkillsError") => {
                match serde_json::from_value::<GlobalSkillsError>(failed.clone()) {
                    Ok(known) if known.reason != GlobalSkillsProblem::Failed => {
                        Self::Problem(known.reason)
                    }
                    Ok(other) => Self::Other(other.detail),
                    Err(_) => Self::Other(error.to_string()),
                }
            }
            _ => Self::Other(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn provider(receives: bool) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": "claudeAgent",
            "driver": "claudeAgent",
            "enabled": true,
            "installed": true,
            "status": "ready",
            "models": [],
            "skills": [],
            "receivesCustomSkills": receives,
        }))
        .unwrap()
    }

    fn draft(name: &str) -> Draft {
        Draft {
            name: format!(" {name} "),
            description: " Reviews a change. ".into(),
            instructions: "\nRead the diff.\n".into(),
        }
    }

    #[test]
    fn a_new_global_skill_takes_no_name_the_agent_already_finds() {
        let own: GlobalSkills = serde_json::from_value(json!({"folders": [
            {"path": "/home/me/.codex/skills", "access": "edit", "skills": []},
            {"path": "/home/me/.agents/skills", "access": "readOnly", "skills": [
                {"name": "deploy", "access": "linked"},
            ]},
        ]}))
        .unwrap();
        let saved = BTreeMap::from([("review".to_owned(), CustomSkill::default())]);
        let check = |name: &str, receives| draft(name).global(&provider(receives), &own, &saved);
        assert_eq!(check("deploy", true), Err(Problem::NameTaken));
        assert_eq!(check("review", true), Err(Problem::NameInTern));
        assert_eq!(check("../deploy", true), Err(Problem::NameInvalid));
        // An agent that does not get the skills written in tern never sees the two together.
        assert_eq!(
            check("review", false),
            Ok(CreateGlobalSkillInput {
                instance_id: "claudeAgent".into(),
                name: "review".into(),
                description: "Reviews a change.".into(),
                instructions: "Read the diff.".into(),
            })
        );
    }

    #[test]
    fn a_file_is_saved_only_with_text_the_server_takes() {
        assert_eq!(check_file(" \n"), Err(FileProblem::Empty));
        assert_eq!(check_file(&"a".repeat(MAX_BYTES)), Ok(()));
        // Bytes, not characters.
        assert_eq!(
            check_file(&"가".repeat(MAX_BYTES / 3 + 1)),
            Err(FileProblem::TooLong)
        );
    }

    #[test]
    fn a_refusal_keeps_the_reason_the_window_words() {
        let failed = |error| Refusal::from(RpcError::Failed(error));
        let error = |reason: &str| json!({"_tag": "GlobalSkillsError", "reason": reason, "detail": "The disk is full."});
        assert_eq!(
            failed(error("changed")),
            Refusal::Problem(GlobalSkillsProblem::Changed)
        );
        // A reason tern does not know is told in the server's words.
        for reason in ["failed", "newer"] {
            assert_eq!(
                failed(error(reason)),
                Refusal::Other("The disk is full.".into())
            );
        }
        assert_eq!(
            failed(json!({"_tag": "EnvironmentAuthorizationError", "message": "No."})),
            Refusal::NotAllowed
        );
        assert_eq!(
            Refusal::from(RpcError::Interrupted),
            Refusal::Other(RpcError::Interrupted.to_string())
        );
    }
}

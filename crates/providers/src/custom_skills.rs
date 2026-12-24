//! The skills the user writes in tern (`customSkills` in a server's settings): a skill as the
//! settings' form edits it, the settings patch that saves it, and the skills each agent lists
//! with them.
//!
//! The rules are the server's (`tern_protocol::skills::apply_patch`), the Agent
//! Skills ones agents read `SKILL.md` by, checked here so the form says what is wrong before the
//! server refuses it.

use std::collections::BTreeMap;

use tern_protocol::server::ServerProvider;
use tern_protocol::skills::CustomSkill;

/// The longest name, in characters.
pub const NAME_MAX: usize = 64;
/// The longest description, in characters.
pub const DESCRIPTION_MAX: usize = 1024;
/// The longest instructions, in characters.
pub const INSTRUCTIONS_MAX: usize = 100_000;

/// Whether the server hands `provider` the skills written in tern, as its snapshot says.
pub fn receives(provider: &ServerProvider) -> bool {
    provider.receives_custom_skills == Some(true)
}

/// The names of the skills `provider` has, in order and each once: the ones it lists, and the
/// ones written in tern, `saved`, when it receives them, which it may not list yet (an agent
/// that lists only when signed in, or only per folder).
pub fn listed<'a>(
    provider: &'a ServerProvider,
    saved: &'a BTreeMap<String, CustomSkill>,
) -> Vec<&'a str> {
    let own = provider.skills.iter().map(|skill| skill.name.as_str());
    let tern = receives(provider)
        .then(|| saved.keys().map(String::as_str))
        .into_iter()
        .flatten();
    let mut names: Vec<&str> = own.chain(tern).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Whether `provider` lists skills only per folder it opened, none for the machine.
pub fn lists_per_folder(provider: &ServerProvider) -> bool {
    provider.skills.is_empty()
        && provider
            .workspace_snapshots
            .iter()
            .flatten()
            .any(|folder| !folder.skills.is_empty())
}

/// What keeps a draft from being saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NameEmpty,
    /// Not 1 to 64 lowercase letters, digits and single hyphens with none at either end.
    NameInvalid,
    /// Another skill where this one goes has the name: one written in tern, or a global one of
    /// the agent.
    NameTaken,
    /// A skill written in tern, which the agent gets too, has the name.
    NameInTern,
    /// The agent of this name already has a skill of its own by the name, which would hide
    /// one of the two.
    NameUsedBy(String),
    DescriptionEmpty,
    DescriptionTooLong,
    InstructionsEmpty,
    InstructionsTooLong,
}

/// A skill as the form edits it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

impl Draft {
    /// The skill saved as `name`, to edit.
    pub fn from_saved(name: &str, skill: &CustomSkill) -> Self {
        Self {
            name: name.to_owned(),
            description: skill.description.clone(),
            instructions: skill.instructions.clone(),
        }
    }

    /// The patch that saves the draft over the one saved as `editing`, `None` for a new skill:
    /// the skill under its name, and its old name removed when it was renamed. `saved` are the
    /// skills written in tern, and `providers` the server's agents with the skills they list.
    pub fn patch(
        &self,
        editing: Option<&str>,
        saved: &BTreeMap<String, CustomSkill>,
        providers: &[ServerProvider],
    ) -> Result<BTreeMap<String, Option<CustomSkill>>, Problem> {
        let name = self.checked_name()?;
        let renamed = editing != Some(name);
        if renamed {
            if saved.contains_key(name) {
                return Err(Problem::NameTaken);
            }
            // A skill written in tern shows in the lists of the agents that get it, so only a
            // name tern does not hold is an agent's own.
            if let Some(agent) = providers.iter().find(|provider| {
                provider.enabled && provider.skills.iter().any(|skill| skill.name == name)
            }) {
                let agent = agent
                    .display_name
                    .clone()
                    .unwrap_or_else(|| agent.instance_id.clone());
                return Err(Problem::NameUsedBy(agent));
            }
        }
        let mut patch = BTreeMap::from([(name.to_owned(), Some(self.checked_text()?))]);
        if let Some(old) = editing.filter(|_| renamed) {
            patch.insert(old.to_owned(), None);
        }
        Ok(patch)
    }

    /// The name, when it is one a skill can have.
    pub(crate) fn checked_name(&self) -> Result<&str, Problem> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(Problem::NameEmpty);
        }
        if !valid_name(name) {
            return Err(Problem::NameInvalid);
        }
        Ok(name)
    }

    /// The description and the instructions, when a skill can have them.
    pub(crate) fn checked_text(&self) -> Result<CustomSkill, Problem> {
        let description = self.description.trim();
        if description.is_empty() {
            return Err(Problem::DescriptionEmpty);
        }
        if description.chars().count() > DESCRIPTION_MAX {
            return Err(Problem::DescriptionTooLong);
        }
        let instructions = self.instructions.trim();
        if instructions.is_empty() {
            return Err(Problem::InstructionsEmpty);
        }
        if instructions.chars().count() > INSTRUCTIONS_MAX {
            return Err(Problem::InstructionsTooLong);
        }
        Ok(CustomSkill {
            description: description.to_owned(),
            instructions: instructions.to_owned(),
        })
    }
}

/// 1 to 64 lowercase letters, digits and hyphens, with no hyphen at either end or two in a row:
/// a name the agents read, and a folder name on every system.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= NAME_MAX
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn draft(name: &str) -> Draft {
        Draft {
            name: name.into(),
            description: " Reviews a change. ".into(),
            instructions: "\nRead the diff.\n".into(),
        }
    }

    fn skill(text: &str) -> CustomSkill {
        CustomSkill {
            description: text.into(),
            instructions: text.into(),
        }
    }

    fn provider(name: &str, driver: &str, enabled: bool, skills: &[&str]) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": driver,
            "driver": driver,
            "displayName": name,
            "enabled": enabled,
            "installed": true,
            "status": "ready",
            "models": [],
            "skills": skills.iter().map(|skill| json!({"name": skill, "enabled": true})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn a_name_is_a_folder_name_the_agents_read() {
        for name in ["review", "a", "pr-2", &"a".repeat(64)] {
            assert!(valid_name(name), "{name}");
        }
        for name in [
            "Review",
            "a b",
            "-a",
            "a-",
            "a--b",
            "a_b",
            "a.b",
            "../x",
            "리뷰",
            &"a".repeat(65),
        ] {
            assert!(!valid_name(name), "{name}");
        }
        assert_eq!(
            draft(" ").patch(None, &BTreeMap::new(), &[]),
            Err(Problem::NameEmpty)
        );
        assert_eq!(
            draft("My Skill").patch(None, &BTreeMap::new(), &[]),
            Err(Problem::NameInvalid)
        );
    }

    #[test]
    fn a_new_name_cannot_be_one_tern_or_an_agent_already_has() {
        let saved = BTreeMap::from([("review".to_owned(), skill("x"))]);
        let agents = [
            provider("Claude", "claudeAgent", true, &["review", "notes"]),
            provider("Off", "codex", false, &["ship"]),
        ];
        assert_eq!(
            draft("review").patch(None, &saved, &agents),
            Err(Problem::NameTaken)
        );
        assert_eq!(
            draft("notes").patch(None, &saved, &agents),
            Err(Problem::NameUsedBy("Claude".into()))
        );
        // A turned-off agent runs no skill, so its names are free.
        assert!(draft("ship").patch(None, &saved, &agents).is_ok());
        // Editing a skill keeps its name, which the agents list as tern's.
        assert!(
            draft("review")
                .patch(Some("review"), &saved, &agents)
                .is_ok()
        );
    }

    #[test]
    fn a_rename_removes_the_old_name_and_text_is_trimmed() {
        let saved = BTreeMap::from([("review".to_owned(), skill("x"))]);
        let patch = draft("check").patch(Some("review"), &saved, &[]).unwrap();
        assert_eq!(
            patch,
            BTreeMap::from([
                (
                    "check".to_owned(),
                    Some(CustomSkill {
                        description: "Reviews a change.".into(),
                        instructions: "Read the diff.".into(),
                    })
                ),
                ("review".to_owned(), None),
            ])
        );
    }

    #[test]
    fn a_skill_needs_a_description_and_instructions_within_limits() {
        let check = |description: &str, instructions: &str| {
            Draft {
                name: "a".into(),
                description: description.into(),
                instructions: instructions.into(),
            }
            .patch(None, &BTreeMap::new(), &[])
        };
        assert_eq!(check(" ", "b"), Err(Problem::DescriptionEmpty));
        assert_eq!(
            check(&"x".repeat(1025), "b"),
            Err(Problem::DescriptionTooLong)
        );
        assert_eq!(check("a", "\n"), Err(Problem::InstructionsEmpty));
        assert_eq!(
            check("a", &"x".repeat(100_001)),
            Err(Problem::InstructionsTooLong)
        );
    }

    #[test]
    fn an_agent_that_receives_the_skills_lists_them_with_its_own_once() {
        let saved = BTreeMap::from([
            ("review".to_owned(), skill("x")),
            ("notes".to_owned(), skill("y")),
        ]);
        let mut codex = provider("Codex", "codex", true, &["review", "deploy"]);
        assert_eq!(listed(&codex, &saved), ["deploy", "review"]);
        codex.receives_custom_skills = Some(true);
        assert_eq!(listed(&codex, &saved), ["deploy", "notes", "review"]);
    }

    #[test]
    fn an_agent_with_skills_only_in_its_folders_lists_them_per_folder() {
        let mut agent = provider("Antigravity", "antigravity", true, &[]);
        assert!(!lists_per_folder(&agent));
        agent.workspace_snapshots = serde_json::from_value(json!([
            {"cwd": "/work", "skills": [{"name": "deploy", "enabled": true}]},
        ]))
        .unwrap();
        assert!(lists_per_folder(&agent));
    }
}

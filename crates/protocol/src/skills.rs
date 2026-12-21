//! The skills the user writes in tern, which a server hands to every agent
//! that reads skills (`customSkills` in its settings, tern's own).
//!
//! A skill is a `SKILL.md` with a name, a description and instructions, as
//! Claude Code and Codex read them. The server keeps each one in a folder of
//! its own and points the agents at it.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

/// One skill the user wrote, under its name in [`custom_skills`]'s map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSkill {
    /// When an agent should use it, which the agent reads before choosing
    /// it.
    pub description: String,
    /// What the agent does when it runs the skill, as Markdown.
    pub instructions: String,
}

/// The settings' `customSkills`. An entry tern cannot read is left out, so
/// one odd skill never hides the rest.
pub(crate) fn custom_skills<'de, D>(input: D) -> Result<BTreeMap<String, CustomSkill>, D::Error>
where
    D: Deserializer<'de>,
{
    let entries = Option::<BTreeMap<String, Value>>::deserialize(input)?.unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter_map(|(name, entry)| Some((name, serde_json::from_value(entry).ok()?)))
        .collect())
}

/// The settings' `customSkills` after a `customSkills` patch, tern's own: each entry replaces one
/// skill whole and `null` removes it, by the Agent Skills rules agents read, since a name is also
/// a folder.
pub fn apply_patch(current: &Value, patch: &Value) -> Result<Value, String> {
    let patch = patch.as_object().ok_or("Expected skills by name.")?;
    let mut skills = current.as_object().cloned().unwrap_or_default();
    for (name, entry) in patch {
        let name = name.trim();
        if entry.is_null() {
            skills.shift_remove(name);
            continue;
        }
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        // An empty part is a hyphen at either end, two in a row, or no name.
        if name.len() > 64 || name.split('-').any(str::is_empty) || !name.bytes().all(allowed) {
            return Err(format!("\"{name}\" is not a valid skill name."));
        }
        let text = |key: &str, max: usize| match entry[key].as_str().map(str::trim) {
            Some(text) if !text.is_empty() && text.chars().count() <= max => Ok(text),
            _ => Err(format!("{name}: {key} must be 1 to {max} characters.")),
        };
        let skill = json!({
            "description": text("description", 1024)?,
            "instructions": text("instructions", 100_000)?,
        });
        skills.insert(name.to_owned(), skill);
    }
    Ok(Value::Object(skills))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(description: &str, instructions: &str) -> Value {
        json!({"description": description, "instructions": instructions})
    }

    #[test]
    fn an_entry_replaces_its_skill_and_null_removes_it() {
        let current = json!({"review": entry("Reviews.", "Read it."), "old": entry("a", "b")});
        let next = apply_patch(
            &current,
            &json!({"old": null, " ship ": entry("  Ships it. ", "\nRun the release.\n")}),
        )
        .unwrap();
        assert_eq!(
            next,
            json!({"review": current["review"], "ship": entry("Ships it.", "Run the release.")})
        );
    }

    #[test]
    fn names_the_agents_cannot_read_are_refused() {
        let skill = entry("a", "b");
        for name in ["Review", "a b", "-a", "a-", "a--b", "a_b", "../x", "", "가"] {
            assert!(
                apply_patch(&json!({}), &json!({(name): skill})).is_err(),
                "{name}"
            );
        }
        assert!(apply_patch(&json!({}), &json!({("a".repeat(65)): skill})).is_err());
        assert!(apply_patch(&json!({}), &json!({("a".repeat(64)): skill})).is_ok());
        // One saved by hand under such a name can still be removed.
        assert_eq!(
            apply_patch(&json!({"Odd": skill}), &json!({"Odd": null})),
            Ok(json!({}))
        );
    }

    #[test]
    fn a_skill_needs_a_description_and_instructions() {
        for skill in [
            entry(" ", "b"),
            entry("a", ""),
            json!({"description": "a"}),
            entry(&"x".repeat(1025), "b"),
            json!("text"),
        ] {
            assert!(apply_patch(&json!({}), &json!({"a": skill})).is_err());
        }
    }
}

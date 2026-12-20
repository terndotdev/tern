//! The skills the user writes in tern, which a server hands to every agent
//! that reads skills (`customSkills` in its settings, tern's own).
//!
//! A skill is a `SKILL.md` with a name, a description and instructions, as
//! Claude Code and Codex read them. The server keeps each one in a folder of
//! its own and points the agents at it.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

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

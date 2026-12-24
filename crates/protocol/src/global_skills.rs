//! A provider's own global skills: the `<name>/SKILL.md` folders its agent
//! reads for every project, such as those in `~/.claude/skills`, which the
//! Skills settings read and change through the server.
//!
//! tern's own: upstream lists skills and changes none. The skills written in
//! tern for every agent are [`crate::skills`]'s.

use serde::{Deserialize, Serialize};

/// Takes a [`GlobalSkillsInput`] and returns [`GlobalSkills`].
pub const LIST_GLOBAL_SKILLS: &str = "provider.skills.list";
/// Takes a [`GlobalSkillInput`] and returns a [`GlobalSkillText`].
pub const READ_GLOBAL_SKILL: &str = "provider.skills.read";
/// Takes a [`CreateGlobalSkillInput`] and returns [`GlobalSkills`], as they
/// are with the new one.
pub const CREATE_GLOBAL_SKILL: &str = "provider.skills.create";
/// Takes an [`UpdateGlobalSkillInput`] and returns [`GlobalSkills`], as they
/// are after the change.
pub const UPDATE_GLOBAL_SKILL: &str = "provider.skills.update";
/// Takes a [`GlobalSkillInput`] and returns [`GlobalSkills`], as they are
/// without it. The skill's whole folder goes, with any file beside its
/// `SKILL.md`.
pub const DELETE_GLOBAL_SKILL: &str = "provider.skills.delete";

/// The longest `SKILL.md` the server reads or writes, in bytes.
pub const MAX_BYTES: usize = 1_000_000;

/// Whose skills to list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSkillsInput {
    pub instance_id: String,
}

/// One skill of a provider instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSkillInput {
    pub instance_id: String,
    /// The folder that holds it, as [`GlobalSkillsFolder::path`] names it.
    pub folder: String,
    /// Its [`GlobalSkill::name`].
    pub name: String,
}

/// A new skill, which goes to the first of the instance's folders. The rules
/// are those of a skill written in tern ([`crate::skills`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGlobalSkillInput {
    pub instance_id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// A skill's `SKILL.md`, to replace whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGlobalSkillInput {
    pub instance_id: String,
    pub folder: String,
    pub name: String,
    pub contents: String,
    /// The [`GlobalSkillText::revision`] that was edited. The server refuses
    /// the change when the file is another by now.
    pub revision: String,
}

/// The global skills of one provider instance, by the folder its agent reads
/// them from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSkills {
    /// In the order the agent reads them. A new skill goes to the first.
    pub folders: Vec<GlobalSkillsFolder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSkillsFolder {
    /// The folder's path on the server, there or not yet.
    pub path: String,
    pub access: SkillAccess,
    /// By name.
    pub skills: Vec<GlobalSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSkill {
    /// Its folder's name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub access: SkillAccess,
}

/// What the server may do with a skill, or with a folder of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillAccess {
    /// Read and change it.
    Edit,
    /// Only read it: the system does not let the server write there.
    ReadOnly,
    /// Neither: it is a link, which may lead out of the provider's folder.
    Linked,
    /// Neither: it cannot be read, is no text or is longer than
    /// [`MAX_BYTES`]. Also what a newer server says that tern does not know.
    #[serde(other)]
    Unreadable,
}

/// A skill's `SKILL.md`, whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSkillText {
    pub contents: String,
    /// Changes whenever the file does.
    pub revision: String,
}

/// Why the server did not do what a method here asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSkillsError {
    pub reason: GlobalSkillsProblem,
    /// In English, for a reason the client does not know.
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GlobalSkillsProblem {
    /// The instance is gone, or tern does not know its global skills.
    Unsupported,
    /// The name, the folder or the text is not one a skill can have.
    Invalid,
    /// The agent already has a global skill by the name.
    Taken,
    /// The skill is no longer there.
    Missing,
    /// The file changed since it was read.
    Changed,
    /// The skill is a link.
    Linked,
    /// The system does not let the server write there.
    ReadOnly,
    /// The file is no text, or longer than [`MAX_BYTES`].
    Unreadable,
    #[serde(other)]
    Failed,
}

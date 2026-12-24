//! The skills the user writes in tern (`customSkills` in the server settings, tern's own) on disk
//! where the agents read them, and what a folder of skills holds.
//!
//! The server keeps them in `<userdata>/skills`, a folder only tern writes, with the same
//! `<name>/SKILL.md` folders in both places an agent looks for skills in a folder it is handed:
//! `.claude/skills` and `.agents/skills`. A driver hands the agent `<userdata>/skills` as an
//! additional directory, or the inner folder as an extra skill root, whichever the agent takes,
//! so no agent's own config folder is written. Which drivers do is
//! `Metadata::receives_custom_skills` in `tern-server-providers`.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The folder in the server's `userdata` that holds the skills.
pub const FOLDER: &str = "skills";

/// Where the server keeps the skills, in its `userdata` folder `state_dir`: the folder an agent
/// takes as an additional directory.
pub fn root(state_dir: &Path) -> PathBuf {
    state_dir.join(FOLDER)
}

/// The folder in `root` with a folder per skill that an agent reading `.claude/skills` finds in
/// an additional directory, and the extra skill root an agent that takes one gets.
pub fn skills_dir(root: &Path) -> PathBuf {
    root.join(".claude").join("skills")
}

/// The same skills where an agent reading `.agents/skills` finds them in an additional
/// directory.
pub fn agents_skills_dir(root: &Path) -> PathBuf {
    root.join(".agents").join("skills")
}

/// The skill roots an agent that takes extra roots gets beside its own, for the server's
/// `userdata` folder `state_dir`.
pub fn extra_roots(state_dir: &Path) -> Vec<PathBuf> {
    vec![skills_dir(&root(state_dir))]
}

/// Whether `root` holds a skill, so an agent is handed the folder only when it has one: an
/// additional directory shows in the agent's prompt.
pub fn has_skills(root: &Path) -> bool {
    fs::read_dir(skills_dir(root)).is_ok_and(|mut entries| entries.next().is_some())
}

/// Whether `name` can be a skill's folder in `skills_dir`: one plain path component. The settings
/// hold names to the skill rules; this keeps a hand-edited file from reaching outside.
pub(crate) fn is_folder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
        && Path::new(name).components().count() == 1
}

/// The `SKILL.md` of skill `name`. The description goes in double quotes, which YAML reads as
/// JSON writes them, so any text stays one value.
pub fn skill_md(name: &str, description: &str, instructions: &str) -> String {
    let description = serde_json::to_string(description.trim()).unwrap_or_default();
    let instructions = instructions.trim();
    format!("---\nname: {name}\ndescription: {description}\n---\n\n{instructions}\n")
}

/// Writes `skills`, the settings' `customSkills`, to both folders of `root`: each skill's
/// `SKILL.md`, rewritten only when it changed, and the folders of skills no longer there removed.
/// The folders are kept even with no skill, so an agent watching one sees the next. An entry that
/// does not read as a skill is skipped.
pub fn write(root: &Path, skills: &Value) -> io::Result<()> {
    let wanted: Vec<(&str, String)> = skills
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| is_folder_name(name))
        .filter_map(|(name, skill)| {
            let description = skill["description"].as_str()?;
            let instructions = skill["instructions"].as_str()?;
            Some((name.as_str(), skill_md(name, description, instructions)))
        })
        .collect();
    for folder in [skills_dir(root), agents_skills_dir(root)] {
        write_folder(&folder, &wanted)?;
    }
    Ok(())
}

/// Makes `folder` hold exactly the `wanted` skills, each a `<name>/SKILL.md` with its text.
fn write_folder(folder: &Path, wanted: &[(&str, String)]) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if wanted.iter().any(|(wanted, _)| OsStr::new(wanted) == name) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    for (name, text) in wanted {
        let dir = folder.join(name);
        fs::create_dir_all(&dir)?;
        let file = dir.join("SKILL.md");
        if fs::read_to_string(&file).is_ok_and(|saved| saved == *text) {
            continue;
        }
        // A whole file or none, for an agent reading it meanwhile.
        let partial = dir.join(".SKILL.md.partial");
        fs::write(&partial, text)?;
        fs::rename(&partial, &file)?;
    }
    Ok(())
}

/// The skills in `folder`, one `<name>/SKILL.md` each, in name order, as a provider lists them
/// (`discoverClaudeSkills` for one root): the folder's name, the `SKILL.md`'s path, its
/// description and who may start it, with `scope`.
pub fn read(folder: &Path, scope: &str) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.trim().is_empty())
        .collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| {
            let path = folder.join(&name).join("SKILL.md");
            let text = fs::read_to_string(&path).ok()?;
            let front = frontmatter(&text);
            let mut skill = json!({
                "name": name.trim(),
                "path": path.display().to_string(),
                "enabled": true,
                "scope": scope,
            });
            if let Some(description) = front.description {
                skill["description"] = json!(description);
            }
            if front.user_invocation_only {
                skill["userInvocationOnly"] = json!(true);
            }
            if front.user_invocable == Some(false) {
                skill["userInvocable"] = json!(false);
            }
            Some(skill)
        })
        .collect()
}

/// What a skill's frontmatter says that a provider's list shows.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Frontmatter {
    pub(crate) description: Option<String>,
    /// `disable-model-invocation`: only a person can start it.
    user_invocation_only: bool,
    /// `user-invocable`: `Some(false)` when only the agent may start it.
    user_invocable: Option<bool>,
}

/// `parseSkillFrontmatter`, for the keys it reads: the block between the opening `---` and the
/// next, as top-level `key: value` lines whose values may be quoted or a `|` or `>` block. A
/// file without one has none of them.
pub(crate) fn frontmatter(text: &str) -> Frontmatter {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Frontmatter::default();
    }
    let block: Vec<&str> = lines.take_while(|line| line.trim_end() != "---").collect();
    let mut found = Frontmatter::default();
    let mut index = 0;
    while index < block.len() {
        let line = block[index];
        index += 1;
        if line.starts_with([' ', '\t', '#']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = if let Some(style) = value.chars().next().filter(|c| matches!(c, '|' | '>')) {
            let start = index;
            while index < block.len()
                && (block[index].trim().is_empty() || block[index].starts_with([' ', '\t']))
            {
                index += 1;
            }
            let lines = block[start..index].iter().map(|line| line.trim());
            if style == '|' {
                lines.collect::<Vec<_>>().join("\n")
            } else {
                lines.collect::<Vec<_>>().join(" ")
            }
        } else {
            scalar(value)
        };
        match key.trim() {
            "description" => {
                let description = value.trim();
                found.description = (!description.is_empty()).then(|| description.to_owned());
            }
            "disable-model-invocation" => {
                found.user_invocation_only = boolean(&value) == Some(true)
            }
            "user-invocable" => found.user_invocable = boolean(&value),
            _ => {}
        }
    }
    found
}

/// A one-line YAML value: quoted as YAML quotes, or plain up to a ` #` comment.
fn scalar(value: &str) -> String {
    if value.starts_with('"')
        && let Ok(Value::String(text)) = serde_json::from_str(value)
    {
        return text;
    }
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return inner.replace("''", "'");
    }
    let plain = value.split(" #").next().unwrap_or(value);
    plain.trim().to_owned()
}

/// `parseFrontmatterBoolean`: YAML 1.1's booleans, which Claude accepts.
fn boolean(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "true" | "yes" | "on" | "y" | "1" => Some(true),
        "false" | "no" | "off" | "n" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn the_folder_holds_exactly_the_saved_skills() {
        let dir = scratch();
        let root = root(dir.path());
        let skills = json!({
            "review": {"description": "Reviews a change.", "instructions": "Read the diff."},
            "deploy": {"description": "Ships it.", "instructions": "Run the release."},
        });
        write(&root, &skills).unwrap();
        let listed: Vec<Value> = read(&skills_dir(&root), "user");
        let names: Vec<&str> = listed.iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(names, ["deploy", "review"]);
        assert_eq!(listed[1]["description"], "Reviews a change.");
        assert!(has_skills(&root));
        let mirrored = read(&agents_skills_dir(&root), "user");
        assert_eq!(mirrored.len(), 2);
        assert_eq!(mirrored[1]["description"], "Reviews a change.");

        // A rename is the old name removed and the new one added.
        let renamed = json!({
            "deploy": {"description": "Ships it.", "instructions": "Run the release."},
            "check": {"description": "Reviews a change.", "instructions": "Read the diff."},
        });
        write(&root, &renamed).unwrap();
        let names: Vec<String> = read(&skills_dir(&root), "user")
            .iter()
            .filter_map(|s| s["name"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(names, ["check", "deploy"]);
        assert!(!agents_skills_dir(&root).join("review").exists());

        // With none left the folders stay, empty, for an agent that watches one.
        write(&root, &json!({})).unwrap();
        assert!(skills_dir(&root).is_dir());
        assert!(agents_skills_dir(&root).is_dir());
        assert!(!has_skills(&root));
    }

    #[test]
    fn a_name_that_leaves_the_folder_is_never_written() {
        let dir = scratch();
        let root = root(dir.path());
        let skill = json!({"description": "x", "instructions": "y"});
        write(
            &root,
            &json!({"../escape": skill, ".hidden": skill, "a/b": skill, "ok": skill}),
        )
        .unwrap();
        let names: Vec<String> = read(&skills_dir(&root), "user")
            .iter()
            .filter_map(|s| s["name"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(names, ["ok"]);
        assert!(!dir.path().join("escape").exists());
    }

    #[test]
    fn a_written_skill_reads_back_as_saved() {
        let text = skill_md("quote", "Says \"hi\": then #stops\nand more", "  Do it.\n");
        let found = frontmatter(&text);
        assert_eq!(
            found.description.as_deref(),
            Some("Says \"hi\": then #stops\nand more")
        );
        assert!(text.ends_with("---\n\nDo it.\n"));
    }

    #[test]
    fn the_frontmatter_says_who_may_start_a_skill() {
        let found = frontmatter(
            "---\nname: x\ndescription: >\n  Folded\n  text\ndisable-model-invocation: yes\nuser-invocable: 'false'\n---\nbody",
        );
        assert_eq!(
            found,
            Frontmatter {
                description: Some("Folded text".into()),
                user_invocation_only: true,
                user_invocable: Some(false),
            }
        );
        assert_eq!(frontmatter("no frontmatter"), Frontmatter::default());
        assert_eq!(
            frontmatter("---\ndescription: plain # note\n---\n").description,
            Some("plain".into())
        );
    }
}

//! The skills a Claude instance lists (`discoverClaudeSkills`, for the roots tern reads): the
//! user's own in the instance's config folder, then the ones the user writes in tern, which every
//! Claude session gets as an additional directory. And the hooks of the user's own settings
//! there, which every session runs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_server_provider::{custom_hooks, custom_skills};

/// Where the config folder `claude_home` keeps the user's own skills. An account folder links the
/// user's (`docs/accounts.md`), so every account has the same.
pub(super) fn folder(claude_home: &str) -> PathBuf {
    Path::new(claude_home).join("skills")
}

/// What [`discover`] and [`hooks`] find, read off the runtime.
pub(super) async fn listed(claude_home: &str, state_dir: &Path) -> (Vec<Value>, Vec<Value>) {
    let (home, state) = (claude_home.to_owned(), state_dir.to_path_buf());
    tokio::task::spawn_blocking(move || (discover(&home, &state), hooks(&home)))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Claude's skills and hooks were not read.");
            Default::default()
        })
}

/// The skills of the config folder `claude_home` and of tern's folder in the server's `userdata`
/// folder `state_dir`, by name. Where both have a name, the config folder's is the one listed, as
/// Claude reads its user skills first.
fn discover(claude_home: &str, state_dir: &Path) -> Vec<Value> {
    let own = custom_skills::read(&folder(claude_home), "user");
    let tern = custom_skills::read(
        &custom_skills::skills_dir(&custom_skills::root(state_dir)),
        "user",
    );
    let mut names = HashSet::new();
    let mut skills: Vec<Value> = own
        .into_iter()
        .chain(tern)
        .filter(|skill| names.insert(skill["name"].as_str().unwrap_or_default().to_owned()))
        .collect();
    skills.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    skills
}

/// The hooks of the user's settings in the config folder `claude_home` (`settings.json`), which
/// Claude Code runs in every folder. An account folder links the user's own file
/// (`docs/accounts.md`), so every account lists the same.
fn hooks(claude_home: &str) -> Vec<Value> {
    std::fs::read_to_string(Path::new(claude_home).join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|settings| custom_hooks::listed(&settings["hooks"]))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_config_folders_skill_wins_over_terns_of_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".claude");
        let state = dir.path().join("userdata");
        for name in ["review", "notes"] {
            let folder = home.join("skills").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("SKILL.md"),
                format!("---\ndescription: own {name}\n---\n"),
            )
            .unwrap();
        }
        let ours = json!({"description": "tern's", "instructions": "x"});
        custom_skills::write(
            &custom_skills::root(&state),
            &json!({"review": ours, "ship": ours}),
        )
        .unwrap();
        let skills = discover(&home.display().to_string(), &state);
        let listed: Vec<(&str, &str)> = skills
            .iter()
            .map(|skill| {
                (
                    skill["name"].as_str().unwrap(),
                    skill["description"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("notes", "own notes"),
                ("review", "own review"),
                ("ship", "tern's")
            ]
        );
    }
}

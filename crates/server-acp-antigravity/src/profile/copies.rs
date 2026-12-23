//! The user's global rules as copies in a profile (`copyAntigravityUserConfigFiles`), on Windows,
//! which links a file only in Developer Mode. Each launch refreshes them. What was copied is
//! written down, so a file the profile has of its own, or that was edited there, stays as it is.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// Keeps what was copied to each file.
const RECORD: &str = ".tern-rule-copies.json";

/// Copies `files` from the `user`'s folder to the `profile`. One that cannot be copied only warns.
pub(super) fn refresh(profile: &Path, user: &Path, files: &[&str]) {
    let record = profile.join(RECORD);
    let mut copies: BTreeMap<String, String> = std::fs::read(&record)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    for name in files {
        let (copy, source) = (profile.join(name), user.join(name));
        if let Err(error) = refresh_one(&copy, &source, name, &mut copies) {
            tracing::warn!(copy = %copy.display(), %error, "Antigravity user configuration is not copied into the profile.");
        }
    }
    let written = serde_json::to_vec(&copies)
        .map_err(io::Error::other)
        .and_then(|text| std::fs::write(&record, text));
    if let Err(error) = written {
        tracing::warn!(%error, "What was copied into the Antigravity profile could not be written down.");
    }
}

fn refresh_one(
    copy: &Path,
    source: &Path,
    name: &str,
    copies: &mut BTreeMap<String, String>,
) -> io::Result<()> {
    // One that cannot be read stays as it is, whichever of the two it is.
    let (current, rules) = (text_of(copy)?, text_of(source)?);
    if current.is_some() && current.as_ref() != copies.get(name) {
        copies.remove(name);
        return Ok(());
    }
    let Some(rules) = rules else {
        if current.is_some() {
            std::fs::remove_file(copy)?;
        }
        copies.remove(name);
        return Ok(());
    };
    if let Some(parent) = copy.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(copy, &rules)?;
    copies.insert(name.to_owned(), rules);
    Ok(())
}

/// The text of the file at `path`, or `None` where there is none.
fn text_of(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_follow_the_users_files_until_the_profile_has_its_own() {
        let scratch = tempfile::tempdir().unwrap();
        let [profile, user] = ["profile", "user"].map(|name| scratch.path().join(name));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(user.join("config")).unwrap();
        let files = ["GEMINI.md", "config/skills.json"];
        let shown = || files.map(|name| std::fs::read_to_string(profile.join(name)).ok());
        let write = |folder: &Path, name: &str, text: &str| {
            std::fs::write(folder.join(name), text).unwrap();
            refresh(&profile, &user, &files);
        };

        refresh(&profile, &user, &files);
        assert_eq!(shown(), [None, None]);
        write(&user, "GEMINI.md", "one");
        write(&user, "config/skills.json", "{}");
        assert_eq!(shown(), [Some("one".into()), Some("{}".into())]);
        write(&user, "GEMINI.md", "two");
        assert_eq!(shown()[0].as_deref(), Some("two"));

        // What was edited in the profile is its own from then on.
        write(&profile, "GEMINI.md", "mine");
        write(&user, "GEMINI.md", "three");
        assert_eq!(shown()[0].as_deref(), Some("mine"));

        let skills = user.join("config/skills.json");
        std::fs::write(&skills, [0xff]).unwrap();
        refresh(&profile, &user, &files);
        assert_eq!(shown()[1].as_deref(), Some("{}"), "it is not text");
        std::fs::remove_file(skills).unwrap();
        refresh(&profile, &user, &files);
        assert_eq!(shown()[1], None);
    }
}

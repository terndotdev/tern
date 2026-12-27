//! What the AI CLIs keep in their own folders in the home folder and tern takes along when the
//! user asks: instructions, skills, commands, rules and settings, without the credentials in them.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_protocol::backup::{BackupAgent, BackupLeftOut, BackupLeftOutReason as Why};

use crate::archive::Item;
use crate::places::{AgentFolder, Names, is_portable, is_private};
use crate::secrets;

const FILE_LIMIT: u64 = 10 * 1024 * 1024;
const FILES_LIMIT: usize = 20_000;
const DEPTH_LIMIT: usize = 16;

/// What there is of one CLI's configuration to take along, and what stays.
#[derive(Default)]
pub struct Found {
    pub items: Vec<Item>,
    pub left_out: Vec<BackupLeftOut>,
}

impl Found {
    pub fn leave(&mut self, path: impl Into<String>, reason: Why) {
        self.left_out.push(BackupLeftOut {
            path: path.into(),
            reason,
        });
    }
}

pub fn collect(home: &Path, agent: BackupAgent) -> Found {
    let folder = AgentFolder::of(agent);
    let mut found = Found::default();
    // Links are followed only within the home folder, since dotfiles are often kept elsewhere
    // in it and linked in place.
    let Ok(home) = tern_server_paths::canonicalize(home) else {
        return found;
    };
    for entry in folder.entries() {
        let from = home.join(folder.folder).join(entry);
        let names = vec![entry.to_owned()];
        add(&home, folder, &from, &names, &mut Vec::new(), &mut found);
    }
    found
}

fn add(
    home: &Path,
    folder: &AgentFolder,
    from: &Path,
    names: &[String],
    above: &mut Vec<PathBuf>,
    found: &mut Found,
) {
    if fs::symlink_metadata(from).is_err() {
        return;
    }
    let shown = format!("~/{}/{}", folder.folder, names.join("/"));
    let Ok(real) = tern_server_paths::canonicalize(from) else {
        return found.leave(shown, Why::Unreadable);
    };
    if !real.starts_with(home) || real == home {
        return found.leave(shown, Why::Link);
    }
    // The names a link leads through count as its own does.
    let inside = real.strip_prefix(home).unwrap_or(&real);
    if inside
        .iter()
        .any(|name| is_private(&name.to_string_lossy()))
    {
        return found.leave(shown, Why::Credential);
    }
    let Ok(metadata) = fs::metadata(&real) else {
        return found.leave(shown, Why::Unreadable);
    };
    if metadata.is_dir() {
        if above.contains(&real) || above.len() >= DEPTH_LIMIT {
            return found.leave(shown, Why::Link);
        }
        let Ok(entries) = fs::read_dir(&real) else {
            return found.leave(shown, Why::Unreadable);
        };
        let mut inside: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
        inside.sort();
        above.push(real.clone());
        let mut taken = Names::default();
        for name in inside {
            let shown = format!("{shown}/{}", name.to_string_lossy());
            match name.to_str() {
                // What tools leave behind is not worth a word; a sign-in is.
                Some(name) if is_private(name) => {
                    if real.join(name).is_file() && !name.eq_ignore_ascii_case(".ds_store") {
                        found.leave(shown, Why::Credential);
                    }
                }
                Some(name) if is_portable(name) && !taken.has(name) => {
                    let names = [names, &[name.to_owned()]].concat();
                    let before = found.items.len();
                    add(home, folder, &real.join(name), &names, above, found);
                    // One that stays behind is in no other's way.
                    if found.items.len() > before {
                        taken.add(name);
                    }
                }
                _ => found.leave(shown, Why::Unreadable),
            }
        }
        above.pop();
        return;
    }
    if !metadata.is_file() {
        return found.leave(shown, Why::Unreadable);
    }
    if metadata.len() > FILE_LIMIT || found.items.len() >= FILES_LIMIT {
        return found.leave(shown, Why::TooLarge);
    }
    let Ok(content) = fs::read(&real) else {
        return found.leave(shown, Why::Unreadable);
    };
    let mut removed = Vec::new();
    let content = match cleaned(names, content, &mut removed) {
        Ok(content) => content,
        Err(reason) => return found.leave(shown, reason),
    };
    for at in removed {
        found.leave(format!("{shown}: {at}"), Why::Credential);
    }
    let executable = is_executable(&metadata, names, &content);
    let mut item = Item::bytes(
        format!("agents/{}/{}", folder.name, names.join("/")),
        content,
    );
    item.executable = executable;
    found.items.push(item);
}

/// The file without its credentials, or why it stays. Only the settings at the top of the folder
/// are taken apart; any other file with a credential in it stays whole.
fn cleaned(names: &[String], content: Vec<u8>, removed: &mut Vec<String>) -> Result<Vec<u8>, Why> {
    let clean = match names {
        [name] if name.ends_with(".json") => {
            let mut value: Value = serde_json::from_slice(&content).map_err(|_| Why::Unreadable)?;
            secrets::json(&mut value, "", removed);
            if removed.is_empty() {
                content
            } else {
                serde_json::to_vec_pretty(&value).map_err(|_| Why::Unreadable)?
            }
        }
        [name] if name.ends_with(".toml") => {
            let text = String::from_utf8(content).map_err(|_| Why::Unreadable)?;
            let clean = secrets::toml(&text, removed).ok_or(Why::Unreadable)?;
            clean.into_bytes()
        }
        [.., name] if secrets::holds_credential(name, &content) => return Err(Why::Credential),
        _ => return Ok(content),
    };
    if secrets::holds_token(&clean) {
        return Err(Why::Credential);
    }
    Ok(clean)
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata, _names: &[String], _content: &[u8]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o100 != 0
}

/// Windows does not say which files may run, so what a file is tells it: a script that arrived on
/// macOS or Linux without that right could not run as a hook.
#[cfg(windows)]
fn is_executable(_metadata: &fs::Metadata, names: &[String], content: &[u8]) -> bool {
    names.last().is_some_and(|name| is_script(name, content))
}

/// Whether a file is a script that macOS and Linux run by its name.
#[cfg(any(windows, test))]
fn is_script(name: &str, content: &[u8]) -> bool {
    content.starts_with(b"#!") || name.to_ascii_lowercase().ends_with(".sh")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_is_known_by_its_first_line_or_its_name() {
        for (name, content, expected) in [
            ("notify", "#!/usr/bin/env python3\n", true),
            ("notify.sh", "echo done\n", true),
            ("NOTIFY.SH", "", true),
            ("notify.ps1", "Write-Output done\n", false),
            ("hooks.json", "{}", false),
            ("README.md", "Start a script with `#!`.\n", false),
            ("sh", "", false),
        ] {
            assert_eq!(is_script(name, content.as_bytes()), expected, "{name}");
        }
    }
}

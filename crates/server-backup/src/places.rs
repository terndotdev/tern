//! What a backup file may hold. Every path in one is checked against this list, both when it is
//! written and when it is read, so a file made by someone else reaches nothing beyond it.

use std::collections::HashSet;

use tern_protocol::backup::{BackupAgent, BackupSection};

pub const MANIFEST: &str = "manifest.json";
pub const APP_SETTINGS: &str = "app/settings.json";
pub const APP_SERVERS: &str = "app/server.json";
pub const APP_MUTED: &str = "app/muted-threads.json";
pub const APP_ACCOUNTS: &str = "app/claude-accounts.json";
pub const SETTINGS: &str = "server/settings.json";
pub const WORKFLOWS: &str = "server/workflows";
pub const DATABASE: &str = "chats/statev2.sqlite";
pub const ATTACHMENTS: &str = "chats/attachments";

pub const SECTIONS: [BackupSection; 3] = [
    BackupSection::App,
    BackupSection::Server,
    BackupSection::Chats,
];

/// What the user chooses to take along or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Section(BackupSection),
    Agent(BackupAgent),
}

/// What tern takes of an AI CLI's own folder. Its sign-in, sessions and caches are outside of
/// these, and so is anything the CLI adds later.
pub struct AgentFolder {
    pub agent: BackupAgent,
    /// Its name in the archive.
    pub name: &'static str,
    /// Its folder in the home folder.
    pub folder: &'static str,
    files: &'static [&'static str],
    folders: &'static [&'static str],
}

pub const AGENTS: [AgentFolder; 3] = [
    AgentFolder {
        agent: BackupAgent::Claude,
        name: "claude",
        folder: ".claude",
        files: &["CLAUDE.md", "settings.json", "keybindings.json"],
        folders: &[
            "skills",
            "agents",
            "commands",
            "rules",
            "hooks",
            "output-styles",
        ],
    },
    AgentFolder {
        agent: BackupAgent::Codex,
        name: "codex",
        folder: ".codex",
        files: &["AGENTS.md", "config.toml", "hooks.json"],
        folders: &["skills", "agents", "prompts", "rules", "hooks"],
    },
    AgentFolder {
        agent: BackupAgent::Gemini,
        name: "gemini",
        folder: ".gemini",
        files: &["GEMINI.md", "settings.json", "hooks.json"],
        folders: &["skills", "agents", "commands", "rules", "hooks"],
    },
];

impl AgentFolder {
    pub fn of(agent: BackupAgent) -> &'static Self {
        match agent {
            BackupAgent::Claude => &AGENTS[0],
            BackupAgent::Codex => &AGENTS[1],
            BackupAgent::Gemini => &AGENTS[2],
        }
    }

    /// The entries of the folder that may go along.
    pub fn entries(&self) -> impl Iterator<Item = &'static str> {
        self.files.iter().chain(self.folders).copied()
    }

    fn takes(&self, rest: &[&str]) -> bool {
        match rest {
            [] => false,
            [file] => self.files.contains(file),
            [folder, inside @ ..] => {
                self.folders.contains(folder) && !inside.iter().any(|name| is_private(name))
            }
        }
    }
}

/// The part `path` belongs to, or `None` when no backup file has such a path.
pub fn part(path: &str) -> Option<Part> {
    let names: Vec<&str> = path.split('/').collect();
    if !names.iter().all(|name| is_portable(name)) {
        return None;
    }
    let section = match names[..] {
        ["app", _] if [APP_SETTINGS, APP_SERVERS, APP_MUTED, APP_ACCOUNTS].contains(&path) => {
            BackupSection::App
        }
        ["server", "settings.json"] => BackupSection::Server,
        ["server", "workflows", file] if file.ends_with(".json") => BackupSection::Server,
        ["chats", "statev2.sqlite"] | ["chats", "attachments", _, ..] => BackupSection::Chats,
        ["agents", name, ref rest @ ..] => {
            let folder = AGENTS.iter().find(|folder| folder.name == name)?;
            return folder.takes(rest).then_some(Part::Agent(folder.agent));
        }
        _ => return None,
    };
    Some(Part::Section(section))
}

/// Whether every OS takes `name` for a file as it is written, `..` and separators not among them.
pub fn is_portable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let device = stem.to_ascii_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|kind| {
        device
            .strip_prefix(kind)
            .is_some_and(|number| number.chars().count() == 1 && number != "0")
    });
    !(name.is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || name.contains(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c))
        || numbered
        || ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()))
}

/// The names a folder has in a backup file. macOS and Windows keep no two that differ only in
/// case, so a file with both could be taken in nowhere.
#[derive(Default)]
pub struct Names(HashSet<String>);

impl Names {
    /// Whether another entry has `name` already, in any case.
    pub fn has(&self, name: &str) -> bool {
        self.0.contains(&name.to_lowercase())
    }

    pub fn add(&mut self, name: &str) {
        self.0.insert(name.to_lowercase());
    }
}

/// Whether a file of this name holds a sign-in, or a folder what tools leave behind. Neither
/// goes along, whatever is in it.
pub fn is_private(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    const NAMES: [&str; 15] = [
        ".aws",
        ".ds_store",
        ".git",
        ".gnupg",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".ssh",
        // Codex puts the skills it comes with in `skills/.system`.
        ".system",
        ".venv",
        "__pycache__",
        "auth.json",
        "node_modules",
        "tokens.json",
        "token.json",
    ];
    const STARTS: [&str; 6] = [
        ".credential",
        ".env",
        "credential",
        "google_accounts",
        "id_",
        "oauth",
    ];
    const ENDS: [&str; 5] = [".key", ".keystore", ".p12", ".pem", ".pfx"];
    NAMES.contains(&name.as_str())
        || STARTS.iter().any(|start| name.starts_with(start))
        || ENDS.iter().any(|end| name.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_backup_file_holds_has_a_place() {
        let claude = Part::Agent(BackupAgent::Claude);
        for (path, expected) in [
            (APP_SETTINGS, Some(Part::Section(BackupSection::App))),
            ("server/workflows/review.json", {
                Some(Part::Section(BackupSection::Server))
            }),
            ("chats/attachments/a/b.png", {
                Some(Part::Section(BackupSection::Chats))
            }),
            ("agents/claude/CLAUDE.md", Some(claude)),
            ("agents/claude/skills/pdf/SKILL.md", Some(claude)),
            ("agents/claude/.credentials.json", None),
            ("agents/claude/skills/pdf/.env", None),
            ("agents/claude/projects/a/session.jsonl", None),
            ("agents/codex/auth.json", None),
            ("agents/codex/skills/.system/a/SKILL.md", None),
            ("agents/gemini/oauth_creds.json", None),
            ("app/tokens.json", None),
            ("server/secrets/a.bin", None),
            ("chats/attachments", None),
            ("chats/attachments/../../secrets/a", None),
            ("chats/attachments/a\\..\\b", None),
            ("chats/attachments/C:", None),
            ("chats/attachments/nul.txt", None),
            ("/etc/passwd", None),
            ("", None),
        ] {
            assert_eq!(part(path), expected, "{path}");
        }
    }
}

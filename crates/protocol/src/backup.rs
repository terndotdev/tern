//! Moving tern to another computer: a server writes what the user chose to a
//! backup file (`docs/backup.md`).
//!
//! Only the tern app that runs the server may call these. The file never
//! holds a credential.

use serde::{Deserialize, Serialize};

/// Takes [`BackupFolders`] and returns a [`BackupSurvey`].
pub const SURVEY_BACKUP: &str = "tern.backup.survey";

/// Takes a [`BackupExportInput`] and returns a [`BackupExported`].
pub const EXPORT_BACKUP: &str = "tern.backup.export";

/// The `_tag` of a [`BackupError`].
pub const BACKUP_ERROR: &str = "BackupError";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupSection {
    /// The app's settings, themes, servers without their tokens, muted
    /// threads and the list of Claude accounts.
    App,
    /// The server's settings with the skills, hooks and MCP servers written
    /// in tern, and the workflow definitions.
    Server,
    /// Projects, threads and what was attached to them.
    Chats,
}

/// An AI CLI whose own configuration folder can go along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupAgent {
    /// `~/.claude`.
    Claude,
    /// `~/.codex`.
    Codex,
    /// `~/.gemini`.
    Gemini,
}

/// Where the app keeps its files on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFolders {
    pub config: String,
    pub data: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSize {
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSectionSize {
    pub section: BackupSection,
    pub size: BackupSize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupAgentSize {
    pub agent: BackupAgent,
    pub size: BackupSize,
}

/// What this computer has to export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSurvey {
    pub sections: Vec<BackupSectionSize>,
    /// The CLIs that have something to take along.
    pub agents: Vec<BackupAgentSize>,
    /// Threads an agent works in, which must end before the chats go along.
    pub running_threads: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupExportInput {
    /// The file to write, an absolute path. One that is there is replaced.
    pub path: String,
    pub folders: BackupFolders,
    pub sections: Vec<BackupSection>,
    #[serde(default)]
    pub agents: Vec<BackupAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupExported {
    pub path: String,
    pub bytes: u64,
    pub left_out: Vec<BackupLeftOut>,
}

/// Something that stayed behind, so the user can bring it over themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupLeftOut {
    /// The file, or the setting inside one.
    pub path: String,
    pub reason: BackupLeftOutReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupLeftOutReason {
    /// It is a credential, or looks like it holds one.
    Credential,
    /// A link that leads out of the home folder.
    Link,
    TooLarge,
    /// It could not be read, or has a name another computer cannot take.
    Unreadable,
}

/// Why a call did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupError {
    /// [`BACKUP_ERROR`].
    #[serde(rename = "_tag")]
    pub tag: String,
    pub reason: BackupErrorReason,
    /// The details, in English.
    pub message: String,
    /// The files or folders it is about.
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupErrorReason {
    /// The caller is not the tern app that runs this server.
    NotAllowed,
    /// Agents still work in threads.
    Running,
    /// Nothing was chosen.
    Nothing,
    /// The database is not whole.
    Damaged,
    /// The folder is not one the file can go in.
    Folder,
    /// A file could not be read or written, for example on a full disk.
    Disk,
}

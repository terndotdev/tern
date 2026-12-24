//! Moving tern to another computer: a server writes what the user chose to a
//! backup file, and another computer's server reads one, shows what it would
//! change and takes it in when it starts again (`docs/backup.md`).
//!
//! Only the tern app that runs the server may call these. The file never
//! holds a credential, so every account needs signing in again.

use serde::{Deserialize, Serialize};

/// Takes [`BackupFolders`] and returns a [`BackupSurvey`].
pub const SURVEY_BACKUP: &str = "tern.backup.survey";

/// Takes a [`BackupExportInput`] and returns a [`BackupExported`].
pub const EXPORT_BACKUP: &str = "tern.backup.export";

/// Takes a [`BackupInspectInput`] and returns a [`BackupPreview`]. It checks
/// the whole file and changes nothing of tern's.
pub const INSPECT_BACKUP: &str = "tern.backup.inspect";

/// Takes a [`BackupImportInput`] and returns a [`BackupStaged`]: what was
/// chosen is ready, and the server takes it in when it starts again. It takes
/// the place of one staged before, also when it fails.
pub const IMPORT_BACKUP: &str = "tern.backup.import";

/// Takes a [`BackupRef`] and drops that import, a staged one too.
pub const DISCARD_BACKUP: &str = "tern.backup.discard";

/// Returns a [`BackupLastImport`].
pub const LAST_BACKUP_IMPORT: &str = "tern.backup.lastImport";

/// The file in the server's base folder that says an import is staged, there
/// until it is taken in or given up. The app looks for it as it starts, since
/// the import replaces files the app reads too.
pub const STAGED_IMPORT: &str = "import-pending.json";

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInspectInput {
    pub path: String,
    pub folders: BackupFolders,
}

/// What a backup file holds and what taking it in would change here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPreview {
    pub import_id: String,
    pub created_at: String,
    pub tern_version: String,
    /// The home folder of the computer it was made on, and this one's, which
    /// replaces it in every path.
    pub home_from: String,
    pub home_to: String,
    pub sections: Vec<BackupSectionSize>,
    pub agents: Vec<BackupAgentPreview>,
    pub projects: Vec<BackupProject>,
    /// What the file brings, and what is here and moves to a backup folder.
    pub incoming: BackupContents,
    pub here: BackupContents,
    /// Scheduled tasks and workflows that were on, which arrive turned off.
    pub turned_off: u32,
    /// Commands the settings in the file have agents run on this computer.
    pub commands: Vec<String>,
    /// What was left out as a credential and has to be entered again.
    pub credentials: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupAgentPreview {
    pub agent: BackupAgent,
    pub size: BackupSize,
    /// The files on this computer it would replace with different ones.
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProject {
    pub title: String,
    /// Its folder where the file was made.
    pub from: String,
    /// The same folder under this computer's home.
    pub to: String,
    /// Whether `to` is a folder here.
    pub exists: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupContents {
    pub projects: u32,
    pub threads: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupImportInput {
    pub import_id: String,
    pub sections: Vec<BackupSection>,
    #[serde(default)]
    pub agents: Vec<BackupAgent>,
    /// Where the projects that moved are now.
    #[serde(default)]
    pub projects: Vec<BackupFolderMove>,
    /// The files the user agreed to replace: every one the preview named for
    /// `agents`.
    #[serde(default)]
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFolderMove {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupStaged {
    pub import_id: String,
    /// Where what is here now goes when the server starts again.
    pub backup: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRef {
    pub import_id: String,
}

/// The import this server took in, or gave up, last.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupLastImport {
    pub outcome: Option<BackupOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupOutcome {
    pub import_id: String,
    pub at: String,
    /// The folder that holds what was here before.
    pub backup: String,
    /// Why nothing was taken in and everything is as it was. `None` when it
    /// worked.
    pub error: Option<String>,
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
    /// The file is not one tern wrote.
    NotABackup,
    /// Another version of tern made it, so the versions have to match first.
    OtherVersion,
    /// The file is cut short or was changed since it was made.
    Damaged,
    /// The file names a place outside of what tern takes in.
    Unsafe,
    /// It would replace files the user did not agree to.
    Replaces,
    /// Two projects would share a folder, or a folder is not one.
    Folder,
    /// The import is gone; the file has to be opened again.
    Expired,
    /// A file could not be read or written, for example on a full disk.
    Disk,
}

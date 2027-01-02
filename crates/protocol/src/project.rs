//! Changes to the projects a server keeps.
//!
//! Ported from `ProjectMutation`, `ProjectReadFile*`, `ProjectWriteFile*`, `ProjectFileFailure`,
//! `ProjectSearchEntries*`, `ProjectListEntries*` and `ProjectSearchContents*` in
//! `upstream/packages/contracts/src/project.ts`.
//! Only the mutations and fields tern sends are here.

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, ProjectId, ThreadId};
use crate::server::NewThreadDefaultsPatch;

/// Takes a [`ReadFileInput`] and returns a [`ReadFileResult`].
pub const READ_FILE: &str = "projects.readFile";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileInput {
    /// The folder a relative path is read from.
    pub cwd: String,
    /// A path relative to `cwd`, or an absolute path on the server.
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileResult {
    pub relative_path: String,
    pub contents: String,
    /// Whether the server cut the contents short.
    pub truncated: bool,
    /// Whether the file lies outside the folder it was read from, through a
    /// link or by its absolute path, so the server will not write it.
    #[serde(default)]
    pub read_only: bool,
}

/// Why the server could not read a file, from `ProjectFileFailure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFileFailure {
    /// The path is outside the folder it was read from, or one the server
    /// keeps to itself.
    WorkspacePathOutsideRoot,
    /// The path leads, through a link, outside that folder.
    ResolvedPathOutsideRoot,
    /// It is a folder or a special file.
    PathNotFile,
    /// It holds binary data, not text.
    BinaryFile,
    /// The server could not reach or read it: it is missing or not allowed.
    OperationFailed,
}

/// A `projects.readFile` failure, from `ProjectReadFileError`: why, when
/// the server said so in a way tern knows, and its message. Upstream's
/// message is the same for every reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFileError {
    pub failure: Option<ReadFileFailure>,
    pub message: String,
}

impl ReadFileError {
    /// The failure in `error`, as the server encoded it, with `message`.
    pub fn from_server(error: &serde_json::Value, message: String) -> Self {
        let failure = error
            .get("failure")
            .and_then(|failure| ReadFileFailure::deserialize(failure).ok());
        Self { failure, message }
    }
}

/// Takes a [`WriteFileInput`] and returns a [`WriteFileResult`]. A failure
/// is a `ProjectWriteFileError`, which carries the same reasons as a read's
/// ([`ReadFileError::from_server`] reads them).
pub const WRITE_FILE: &str = "projects.writeFile";

/// The longest path the server writes, in UTF-16 units
/// (`PROJECT_WRITE_FILE_PATH_MAX_LENGTH`).
pub const WRITE_FILE_PATH_MAX_LENGTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteFileInput {
    /// A folder the server knows: a project's, one it tracks, or a
    /// worktree.
    pub cwd: String,
    /// A path inside `cwd`, relative to it.
    pub relative_path: String,
    /// The whole file. A file that started with a byte order mark keeps it.
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteFileResult {
    pub relative_path: String,
}

/// Takes a [`SearchEntriesInput`] and returns a [`SearchEntriesResult`].
pub const SEARCH_ENTRIES: &str = "projects.searchEntries";

/// The most entries the server returns for one search.
pub const SEARCH_ENTRIES_MAX_LIMIT: u32 = 200;

/// The longest query the server takes, in characters.
pub const SEARCH_ENTRIES_QUERY_MAX_LENGTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntriesInput {
    /// The project's folder.
    pub cwd: String,
    /// Trimmed, at most [`SEARCH_ENTRIES_QUERY_MAX_LENGTH`] characters. The
    /// server matches it loosely against each path and ranks the entries.
    pub query: String,
    /// One to [`SEARCH_ENTRIES_MAX_LIMIT`].
    pub limit: u32,
    /// Only entries of this kind, or both when `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<EntryKind>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntriesResult {
    /// Best match first.
    pub entries: Vec<ProjectEntry>,
    /// Whether more entries matched than the limit let through.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectEntry {
    /// Relative to the project's folder, with `/` between parts.
    pub path: String,
    pub kind: EntryKind,
    /// Whether Git ignores it. Only a folder's listing says so.
    #[serde(default)]
    pub ignored: bool,
}

/// Takes a [`ListEntriesInput`] and returns a [`ListEntriesResult`].
pub const LIST_ENTRIES: &str = "projects.listEntries";

/// What `failure` says in the error of a listing when the project's folder is
/// not there.
pub const ROOT_NOT_FOUND: &str = "workspace_root_not_found";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListEntriesInput {
    /// The project's folder.
    pub cwd: String,
    /// The folder to list, relative to `cwd`, with `""` for `cwd` itself.
    /// The server lists only that folder's children, with `.git` left out
    /// and the entries Git ignores marked.
    pub directory_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListEntriesResult {
    /// In the order the file system gave them.
    pub entries: Vec<ProjectEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Directory,
}

/// Takes a [`SearchContentsInput`] and returns a [`SearchContentsResult`].
pub const SEARCH_CONTENTS: &str = "projects.searchContents";

/// The most matching lines the server returns for one search.
pub const SEARCH_CONTENTS_MAX_LIMIT: u32 = 500;

/// The longest query the server takes, in UTF-16 code units as JavaScript
/// counts a string's length.
pub const SEARCH_CONTENTS_QUERY_MAX_LENGTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchContentsInput {
    /// The project's folder.
    pub cwd: String,
    /// Not empty, at most [`SEARCH_CONTENTS_QUERY_MAX_LENGTH`] long, and not
    /// trimmed: spaces count in a search of the text.
    pub query: String,
    /// One to [`SEARCH_CONTENTS_MAX_LIMIT`].
    pub limit: u32,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchContentsResult {
    /// Each matching line, grouped by file in the server's order.
    pub matches: Vec<ContentMatch>,
    /// Whether more lines matched than the limit let through.
    pub truncated: bool,
    /// Why the query was not a valid regular expression, when the server
    /// searched for it as plain text instead.
    #[serde(default)]
    pub regex_fallback_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentMatch {
    /// Relative to the project's folder, with `/` between parts.
    pub path: String,
    /// Counted from one.
    pub line_number: u32,
    pub line_content: String,
    pub match_ranges: Vec<MatchRange>,
}

/// Where a match is in its line, in UTF-16 code units as JavaScript indexes a
/// string, not bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct MatchRange {
    pub start: usize,
    pub end: usize,
}

/// What `failure` says in the error of a search the server could not run
/// because it is still reading the project's files for the first time.
pub const SEARCH_INDEX_SCAN_TIMED_OUT: &str = "search_index_scan_timed_out";

/// Takes a [`ProjectMutation`]. The change arrives on the shell stream, and tern
/// reads the reply only to a [`ProjectMutation::ChangeFolder`]
/// ([`ChangedFolder`]).
pub const PROJECTS_MUTATE: &str = "projects.mutate";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProjectMutation {
    #[serde(rename = "project.create", rename_all = "camelCase")]
    Create {
        command_id: CommandId,
        project_id: ProjectId,
        title: String,
        /// The folder the project works in, as an absolute path on the server.
        workspace_root: String,
    },
    #[serde(rename = "project.update", rename_all = "camelCase")]
    Rename {
        command_id: CommandId,
        project_id: ProjectId,
        title: String,
    },
    /// Points the project at the folder it was moved to. The files are moved
    /// already: the server moves none. Only a server that says
    /// `projectFolderChange` takes it (`crate::server::EnvironmentCapabilities`).
    #[serde(rename = "project.update", rename_all = "camelCase")]
    ChangeFolder {
        command_id: CommandId,
        project_id: ProjectId,
        /// An absolute path on the server.
        workspace_root: String,
        /// Whether the user said that the folder is the right one although it
        /// is another repository's, or none's
        /// ([`FolderRefusal::OtherRepository`]). A field of tern's own.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        allow_other_repository: bool,
    },
    #[serde(rename = "project.updateThreadDefaults", rename_all = "camelCase")]
    UpdateThreadDefaults {
        command_id: CommandId,
        project_id: ProjectId,
        defaults: NewThreadDefaultsPatch,
    },
    /// Removes the project from the server. Its folder stays on disk.
    #[serde(rename = "project.delete", rename_all = "camelCase")]
    Delete {
        command_id: CommandId,
        project_id: ProjectId,
        /// Remove it even while it has threads, which go with it.
        force: bool,
    },
}

/// What the server answers a [`ProjectMutation::ChangeFolder`] with: the
/// project, and in a field of tern's own what did not come along.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFolder {
    /// `None` from a server that does not know how to change a folder.
    #[serde(default)]
    pub folder_change: Option<FolderChange>,
}

/// What a change of a project's folder left for the user to look at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderChange {
    /// The threads' worktrees that Git does not find from the new folder.
    #[serde(default)]
    pub broken_worktrees: Vec<BrokenWorktree>,
    /// Claude's memories of the project that were not copied to the new folder's.
    #[serde(default)]
    pub memories_left: Vec<MemoryLeft>,
}

impl FolderChange {
    pub fn is_whole(&self) -> bool {
        self.broken_worktrees.is_empty() && self.memories_left.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokenWorktree {
    pub path: String,
    /// What Git said, or `None` when it said nothing.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A memory Claude Code keeps for the project's old folder, which stays there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryLeft {
    pub from: String,
    pub to: String,
    /// Why copying it failed, or `None` when the new folder has a memory of its
    /// own, which is never written over.
    #[serde(default)]
    pub error: Option<String>,
}

/// Why the server did not change a project's folder, from the `folderRefusal`
/// of its error, a field of tern's own. Nothing changed then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "reason",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FolderRefusal {
    /// Nothing is at `path`.
    NotFound { path: String },
    /// What is at `path` is no folder.
    NotFolder { path: String },
    /// It only holds a repository's worktrees and is no checkout itself.
    HoldsWorktrees { path: String },
    /// The project titled `project` has the folder.
    Taken { project: String },
    /// An agent works in the thread titled `thread`.
    ThreadRunning { thread: String },
    /// A step of the workflow run titled `run` is running.
    StepRunning { run: String },
    /// A terminal is open in the old folder, in the thread titled `thread`
    /// when it is one's.
    TerminalOpen {
        #[serde(default)]
        thread: Option<String>,
    },
    /// The project is a Git project, and the folder is not of its repository:
    /// of another one, or of none unless `is_repository`. The user may say it
    /// is right all the same (`allow_other_repository`).
    OtherRepository { is_repository: bool },
    /// One a newer server knows.
    #[serde(other)]
    Unknown,
}

impl FolderRefusal {
    /// The refusal in `error`, as the server encoded it.
    pub fn from_server(error: &serde_json::Value) -> Option<Self> {
        Self::deserialize(error.get("folderRefusal")?).ok()
    }
}

/// The `code` of the failure of a turn that could not start because the
/// project's folder is not there. The user can point the project at the folder
/// it was moved to ([`ProjectMutation::ChangeFolder`]).
pub const PROJECT_FOLDER_MISSING: &str = "project_folder_missing";

/// Makes the server's No project and its folder unless they are there, and
/// returns an [`EnsureScratchResult`]. Threads without a project belong to it,
/// each working in a new folder of its own. Takes an empty object. Only a
/// server whose config has a `scratchWorkspaceRoot` can.
pub const ENSURE_SCRATCH: &str = "projects.ensureScratch";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureScratchResult {
    pub project_id: ProjectId,
}

/// Takes a [`CreateFromThreadInput`] and returns a [`CreateFromThreadResult`].
/// Turns a No project thread's folder into a project in place and moves every
/// thread working in that folder into it. Only a server whose environment
/// advertises `threadProjectFromScratch` can.
pub const CREATE_FROM_THREAD: &str = "projects.createFromThread";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFromThreadInput {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFromThreadResult {
    pub project_id: ProjectId,
}

//! What agy keeps on disk under its profile, ported from upstream's
//! `apps/server/src/provider/acp/AntigravityProfilePaths.ts` and `AntigravityChildWork.ts`: the
//! session database's steps, the children's transcripts and inboxes, and the records agy 1.5
//! writes for detached children and swarm workers. The readers block on files and SQLite, so the
//! flavor runs them off the runtime's threads.
//!
//! - [`paths`]: entries proven to sit at their literal path below the profile.
//! - [`proto`]: the steps' protobuf fields this reader decodes.
//! - [`launches`]: what a subagent call launches, and the batch text tern stores for it.
//! - [`records`]: the record that proves which children a subagent call launched.
//! - [`transcript`]: a child's `transcript.jsonl`, and its steps in the child work view.
//! - [`entries`]: a transcript as the subagent timeline's entries.
//! - [`child_work`]: the subagent transcript and child work reads.
//! - [`activity`]: children still at work, a pending reply and the model a session ran.
//! - [`turn_outcome`]: a failure a clean stop hid, from the session's own log.
//! - [`runtime_temp`]: the sweep of a session's runtime temp folder.
//! - [`session_files`]: the conversation a throwaway runtime left, removed after it.
//!
//! Upstream reads every record under `antigravity-acp`, the app data folder of the agy it starts
//! itself. tern also runs the user's own agy, which keeps its app data in `antigravity-cli` (its
//! default without `--app-data-dir`), so every reader here takes the folder as an [`AppDataDir`].

pub mod activity;
pub mod child_work;
pub mod entries;
pub mod launches;
pub mod paths;
pub mod proto;
pub mod records;
pub mod runtime_temp;
pub mod session_files;
pub mod transcript;
pub mod turn_outcome;

/// The folder below the profile where agy keeps its app data (`--app-data-dir`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppDataDir {
    /// `antigravity-acp`: the agy tern starts with its own profile, as upstream does.
    Managed,
    /// `antigravity-cli`: the user's own agy, which runs without `--app-data-dir`.
    Local,
}

impl AppDataDir {
    /// The folder's name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Managed => "antigravity-acp",
            Self::Local => "antigravity-cli",
        }
    }
}

/// One open reads at most this much of a step or record; past any bound nothing is proven.
pub(crate) const MAX_STEP_BYTES: u64 = 1024 * 1024;
/// The most of a transcript's tail one read keeps.
pub(crate) const TRANSCRIPT_BYTE_CAP: u64 = 256 * 1024;

/// `NATIVE_ID` (`/^[A-Za-z0-9-]{1,64}$/`): a session or conversation id safe to name a path.
pub(crate) fn is_native_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A conversation's `brain/<id>/.system_generated` folder, followed by `rest`.
pub(crate) fn brain_segments<'a>(
    app_data: AppDataDir,
    conversation_id: &'a str,
    rest: &[&'a str],
) -> Vec<&'a str> {
    let mut segments = vec![
        app_data.name(),
        "brain",
        conversation_id,
        ".system_generated",
    ];
    segments.extend_from_slice(rest);
    segments
}

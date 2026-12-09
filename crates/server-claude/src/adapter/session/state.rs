//! What a session keeps, under its lock.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

/// A session's state.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub closed: bool,
    /// The native session the live query runs, when one runs (`queryContext.nativeThreadId`).
    pub live_native_thread: Option<String>,
    /// Native sessions that hold a conversation, so a turn resumes them instead of starting
    /// them under their id (`openedNativeThreads`).
    pub opened_native_threads: HashSet<String>,
    /// Native sessions Claude Code reported gone on resume; `resumeThread` fails them into a
    /// fresh session (`missingNativeThreads`).
    pub missing_native_threads: HashSet<String>,
    /// The title tern last applied to each native session, so a turn renames it only when the
    /// thread's title changed (`appliedSessionTitles`).
    pub applied_session_titles: HashMap<String, String>,
    /// The provider thread last seen for each native session (`lastProviderThreadByNativeThread`).
    pub last_provider_thread: HashMap<String, Map<String, Value>>,
}

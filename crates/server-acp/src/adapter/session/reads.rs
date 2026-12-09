//! The flavor's disk reads a change needs, made before the change takes the session's lock.
//! Upstream reads them where the change needs them, in the same fiber; here the lock is a std
//! mutex held on an async worker, so a change that may need a read has it read on the blocking
//! pool first. What the change did not use is dropped with the guard. A change no caller read
//! ahead for still reads in place, off the async worker but under the lock
//! ([`blocking_in_place`]).

use std::collections::HashMap;

use serde_json::Value;

use super::Session;
use super::subagents::SubagentKey;

/// Runs a blocking read where it is needed: off the async worker when the runtime has others
/// to move its tasks to, in place otherwise.
pub(crate) fn blocking_in_place<T>(read: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(read)
        }
        _ => read(),
    }
}

/// The reads made for one change; those it did not use are dropped with it. It takes the
/// session's lock to drop them, so it must outlive any guard of the lock.
pub(crate) struct Reads<'a> {
    session: &'a Session,
    /// Subagents whose last transcript was read (`State::final_transcripts`).
    transcripts: Vec<SubagentKey>,
    /// Files tool calls name (`State::tool_call_files`).
    files: Vec<String>,
    /// The executed model (`State::executed_model`).
    model: bool,
}

impl Drop for Reads<'_> {
    fn drop(&mut self) {
        if self.transcripts.is_empty() && self.files.is_empty() && !self.model {
            return;
        }
        let mut state = self.session.lock();
        for key in &self.transcripts {
            state.final_transcripts.remove(key);
        }
        for path in &self.files {
            state.tool_call_files.remove(path);
        }
        if self.model {
            state.executed_model = None;
        }
    }
}

impl Session {
    fn reads(&self) -> Reads<'_> {
        Reads {
            session: self,
            transcripts: Vec::new(),
            files: Vec::new(),
            model: false,
        }
    }

    /// For a turn's end: the last transcripts of the subagents it ends, and the model the
    /// agent ran the turn on.
    pub(crate) async fn read_turn_end(&self) -> Reads<'_> {
        let mut reads = self.reads();
        reads.transcripts = self.read_turn_end_transcripts().await;
        let session_id = self
            .lock()
            .active_turn
            .as_ref()
            .map(|turn| turn.native_thread_id.clone());
        if let Some(session_id) = session_id {
            reads.model = self.read_executed_model(session_id).await;
        }
        reads
    }

    /// For an update: the last transcript of a subagent it ends, and the files its tool calls
    /// read.
    pub(crate) async fn read_update(&self, notification: &Value) -> Reads<'_> {
        let mut reads = self.reads();
        reads.transcripts = self.read_update_transcripts(notification).await;
        reads.files = self
            .read_tool_call_files(self.flavor.tool_call_files(notification))
            .await;
        reads
    }

    /// For a turn's start on `session_id`: the last transcripts of carried-over subagents
    /// whose ends show. A continuation run also replays its buffered updates, which may end
    /// any subagent and read files, and may complete at once.
    pub(crate) async fn read_turn_start(&self, session_id: &str, continuation: bool) -> Reads<'_> {
        let mut reads = self.reads();
        if !continuation {
            reads.transcripts = self.read_carried_transcripts(session_id).await;
            return reads;
        }
        reads.transcripts = self
            .read_final_transcript_keys(Session::subagents_to_end)
            .await;
        let paths = {
            let state = self.lock();
            state
                .wakes
                .buffer
                .iter()
                .flat_map(|notification| self.flavor.tool_call_files(notification))
                .collect()
        };
        reads.files = self.read_tool_call_files(paths).await;
        reads.model = self.read_executed_model(session_id.to_owned()).await;
        reads
    }

    /// For subagents `pick` names, which the change may end.
    pub(crate) async fn read_subagent_ends(
        &self,
        pick: impl FnOnce(&super::state::State) -> Vec<SubagentKey>,
    ) -> Reads<'_> {
        let mut reads = self.reads();
        reads.transcripts = self.read_final_transcript_keys(pick).await;
        reads
    }

    /// `executedModel` of `session_id`, read off the lock; true when read.
    async fn read_executed_model(&self, session_id: String) -> bool {
        if !self.flavor.reads_executed_model() {
            return false;
        }
        let flavor = self.flavor.clone();
        let read = session_id.clone();
        let Ok(model) = tokio::task::spawn_blocking(move || flavor.executed_model(&read)).await
        else {
            return false;
        };
        self.lock().executed_model = Some((session_id, model));
        true
    }

    /// The files `paths` names, read off the lock; returns those read.
    async fn read_tool_call_files(&self, mut paths: Vec<String>) -> Vec<String> {
        paths.sort();
        paths.dedup();
        if paths.is_empty() {
            return paths;
        }
        let flavor = self.flavor.clone();
        let Ok(files) = tokio::task::spawn_blocking(move || {
            paths
                .into_iter()
                .map(|path| {
                    let file = flavor.read_tool_call_file(&path);
                    (path, file)
                })
                .collect::<HashMap<_, _>>()
        })
        .await
        else {
            return Vec::new();
        };
        let read = files.keys().cloned().collect();
        self.lock().tool_call_files.extend(files);
        read
    }

    /// `executedModel` for the turn ending on `session_id`: the read made off the lock for it,
    /// or one made here.
    pub(crate) fn executed_model(
        &self,
        state: &mut super::state::State,
        session_id: &str,
    ) -> Option<String> {
        if !self.flavor.reads_executed_model() {
            return None;
        }
        match state.executed_model.take() {
            Some((read, model)) if read == session_id => model,
            _ => blocking_in_place(|| self.flavor.executed_model(session_id)),
        }
    }
}

//! The runs that ended before the ones a server sends by itself, which come a
//! page at a time as the user asks for them.
//!
//! What a server sends holds only the last runs to end, so each one that ends
//! pushes another out. Those stay here, so that what the user has loaded has
//! no gap and starts where the server's own runs stop.

use tern_core::RpcError;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    WorkflowHistoryCursor, WorkflowHistoryPage, WorkflowRun, WorkflowRunsSnapshot,
};

use super::{Failure, has_ended};

/// The runs that ended before those of a snapshot.
#[derive(Debug, Default)]
pub struct Older {
    runs: Vec<WorkflowRun>,
    /// Where the next page goes on. `None` once every run is here.
    next: Option<WorkflowHistoryCursor>,
    /// The page that is on its way.
    asked: Option<PageId>,
    /// The number of the last page asked for.
    last_page: u64,
    failure: Option<Failure>,
}

/// Names a page among those asked of its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageId(u64);

/// How the server answered for a page, for
/// [`Workflows::take_older`](super::state::Workflows::take_older).
#[derive(Debug)]
pub struct OlderPage {
    pub(crate) id: PageId,
    pub(crate) result: Result<WorkflowHistoryPage, RpcError>,
}

impl Older {
    /// Whether the server has more.
    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }

    pub fn is_loading(&self) -> bool {
        self.asked.is_some()
    }

    /// Why the last page asked for did not come. Asking again puts it away.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub(super) fn runs(&self) -> &[WorkflowRun] {
        &self.runs
    }

    /// Goes on from `now`, which takes the place of `before`.
    pub(super) fn follow(
        &mut self,
        before: Option<&WorkflowRunsSnapshot>,
        now: &WorkflowRunsSnapshot,
    ) {
        let holds = |run: &WorkflowRunId| now.runs.iter().any(|held| held.run_id == *run);
        let ended: Vec<&WorkflowRun> = before
            .iter()
            .flat_map(|before| &before.runs)
            .filter(|run| has_ended(run))
            .collect();
        // One of them still there means that no run ended in between unseen.
        // Without one there may be a gap.
        if !ended.iter().any(|run| holds(&run.run_id)) {
            self.forget();
        } else {
            let pushed_out = ended.into_iter().filter(|run| !holds(&run.run_id));
            self.runs.retain(|run| !holds(&run.run_id));
            self.runs.splice(0..0, pushed_out.cloned());
        }
        if self.runs.is_empty() {
            self.next = now.history.clone();
        }
    }

    /// Lets go of every run, and of the page on its way.
    pub(super) fn forget(&mut self) {
        self.runs.clear();
        self.next = None;
        self.asked = None;
        self.failure = None;
    }

    /// Takes the next page as on its way and says where it goes on. `None`
    /// while one is, or once there is no more.
    pub(super) fn begin(&mut self) -> Option<(PageId, WorkflowHistoryCursor)> {
        if self.is_loading() {
            return None;
        }
        let next = self.next.clone()?;
        self.last_page += 1;
        let id = PageId(self.last_page);
        self.asked = Some(id);
        self.failure = None;
        Some((id, next))
    }

    /// Takes in the page that was on its way. One asked for before these runs
    /// were let go of changes nothing.
    pub(super) fn finish(&mut self, page: OlderPage) {
        if self.asked != Some(page.id) {
            return;
        }
        self.asked = None;
        match page.result {
            Ok(page) => {
                self.runs.extend(page.runs);
                self.next = page.next;
            }
            // The connection went, which the page says for all the runs.
            Err(RpcError::Interrupted | RpcError::Closed(_)) => {}
            Err(error) => self.failure = Some(Failure::said(&error)),
        }
    }
}

#[cfg(test)]
mod tests;

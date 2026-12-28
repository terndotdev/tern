//! The runs that ended before the ones a server sends by itself, which come a
//! page at a time as the user asks for them.
//!
//! What a server sends holds only the last runs to end, so each one that ends
//! pushes another out. Those stay here, so that what the user has loaded has
//! no gap and starts where the server's own runs stop.
//!
//! A person can delete one of them, rename it, or pin it, which has the server
//! send it by itself. A server says when that last happened, and what is here
//! is then read again.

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
    /// Where the first page goes on, behind the runs the server sends by itself.
    first: Option<WorkflowHistoryCursor>,
    /// Where the next page goes on. `None` once every run is here.
    next: Option<WorkflowHistoryCursor>,
    /// The page that is on its way, and where it goes on.
    asked: Option<(PageId, WorkflowHistoryCursor)>,
    /// The number of the last page asked for.
    last_page: u64,
    /// The revision at which a person last changed a run that had ended.
    changed: u64,
    /// How many of these runs are to be read again, from the first, since they
    /// were read before that.
    outdated: Option<usize>,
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

    /// Whether what is here is to be read again, and is not on its way.
    pub(super) fn is_outdated(&self) -> bool {
        self.outdated.is_some() && !self.is_loading()
    }

    /// How many runs the page on its way has to bring, if there are as many.
    pub(super) fn wanted(&self) -> usize {
        self.outdated.unwrap_or(1)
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
        let in_page = |run: &&WorkflowRun| has_ended(run) && run.pinned_at.is_none();
        let held = |run: &WorkflowRunId| now.runs.iter().find(|held| held.run_id == *run);
        let ended: Vec<&WorkflowRun> = before
            .iter()
            .flat_map(|before| &before.runs)
            .filter(in_page)
            .collect();
        // One of them still there means that no run ended in between unseen.
        // Without one there may be a gap.
        let mut still = ended.iter().filter_map(|run| held(&run.run_id));
        if still.any(|run| in_page(&run)) {
            // One ahead of where the pages start, and not sent, was deleted.
            let stays = |run: &WorkflowRun| {
                let first = now.history.as_ref();
                held(&run.run_id).is_none() && first.is_some_and(|first| is_behind(run, first))
            };
            let pushed_out = ended.into_iter().filter(|run| stays(run));
            self.runs.retain(stays);
            self.runs.splice(0..0, pushed_out.cloned());
        } else {
            self.forget();
        }
        self.first = now.history.clone();
        if now.history_revision > self.changed {
            self.changed = now.history_revision;
            // The page on its way may have been read before the change too.
            let asked = usize::from(self.asked.take().is_some());
            let known = self.runs.len();
            let known = self.outdated.map_or(known + asked, |more| more.max(known));
            self.outdated = Some(known).filter(|known| *known > 0 && self.first.is_some());
        }
        if self.runs.is_empty() {
            self.next = self.first.clone();
        }
    }

    /// Lets go of every run, and of the page on its way.
    pub(super) fn forget(&mut self) {
        *self = Self {
            last_page: self.last_page,
            ..Self::default()
        };
    }

    /// Takes the next page as on its way and says where it goes on. `None`
    /// while one is, or once there is no more.
    pub(super) fn begin(&mut self) -> Option<(PageId, WorkflowHistoryCursor)> {
        if self.is_loading() {
            return None;
        }
        let from = match self.outdated {
            Some(_) => self.first.clone()?,
            None => self.next.clone()?,
        };
        self.last_page += 1;
        let id = PageId(self.last_page);
        self.asked = Some((id, from.clone()));
        self.failure = None;
        Some((id, from))
    }

    /// Takes in the page that was on its way, while `now` is what the server
    /// sends by itself. One asked for before these runs were let go of, or
    /// before one of them was changed, changes nothing.
    pub(super) fn finish(&mut self, page: OlderPage, now: Option<&WorkflowRunsSnapshot>) {
        let Some((_, from)) = self.asked.take_if(|(id, _)| *id == page.id) else {
            return;
        };
        match page.result {
            Ok(page) => {
                // Read again, they take the place of what was read before.
                self.runs.retain(|run| !is_behind(run, &from));
                // One that was just unpinned is still among those.
                let held = |run: &WorkflowRun| {
                    let mut held = now.iter().flat_map(|now| &now.runs);
                    held.any(|held| held.run_id == run.run_id)
                };
                self.runs
                    .extend(page.runs.into_iter().filter(|run| !held(run)));
                self.next = page.next;
                self.outdated = None;
            }
            // The connection went, which the page says for all the runs.
            Err(RpcError::Interrupted | RpcError::Closed(_)) => {}
            Err(error) => self.failure = Some(Failure::said(&error)),
        }
    }
}

/// Whether `run` is on the pages behind `cursor`, in the order the server has
/// the runs that ended.
fn is_behind(run: &WorkflowRun, cursor: &WorkflowHistoryCursor) -> bool {
    let ended = run.ended_at.as_ref().unwrap_or(&run.updated_at);
    (ended, run.run_id.as_str()) < (&cursor.ended_at, cursor.run_id.as_str())
}

#[cfg(test)]
mod tests;

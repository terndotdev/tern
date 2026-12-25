//! Where the issues linked to the threads of a graph stand. A thread's link does not say, unlike
//! that of a pull request, so they are read from their tracker while someone follows the graphs,
//! and kept for everyone who does.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tern_protocol::ids::ProjectId;
use tern_protocol::issue_list::IssueState;
use tokio::sync::watch;

/// How often an issue is read again while it is followed.
pub(super) const READ_EVERY: Duration = Duration::from_secs(60);
/// How long an issue is kept once no one follows it.
const KEPT: Duration = Duration::from_secs(60 * 60);

/// Reads the issues of a project by their addresses. One it cannot read is left out.
pub type Read = dyn Fn(ProjectId, Vec<String>) -> Pin<Box<dyn Future<Output = HashMap<String, IssueState>> + Send>>
    + Send
    + Sync;

struct Kept {
    /// `None` until it was read once.
    state: Option<IssueState>,
    asked: Instant,
}

struct Shared {
    read: Box<Read>,
    /// By address.
    kept: Mutex<HashMap<String, Kept>>,
    changes: watch::Sender<()>,
}

/// Clones share what was read.
#[derive(Clone)]
pub struct IssueStates(Arc<Shared>);

impl IssueStates {
    pub fn new(read: Box<Read>) -> Self {
        Self(Arc::new(Shared {
            read,
            kept: Mutex::default(),
            changes: watch::Sender::new(()),
        }))
    }

    /// Wakes when an issue is in another state than before.
    pub(super) fn changes(&self) -> watch::Receiver<()> {
        self.0.changes.subscribe()
    }

    fn kept(&self) -> Option<MutexGuard<'_, HashMap<String, Kept>>> {
        let kept = self.0.kept.lock();
        kept.map_err(|_| {
            tracing::error!("Issue states are lost. Restart the server to read them again.");
        })
        .ok()
    }

    /// Where the issue at `url` stood when it was last read.
    pub(super) fn state(&self, url: &str) -> Option<IssueState> {
        self.kept()?.get(url)?.state.clone()
    }

    /// Reads those of `issues` that were not asked for lately, each by its project and address,
    /// without waiting for them.
    pub(super) fn follow<'a>(&self, issues: impl Iterator<Item = (&'a ProjectId, &'a str)>) {
        let now = Instant::now();
        let mut due: HashMap<ProjectId, Vec<String>> = HashMap::new();
        {
            let Some(mut kept) = self.kept() else { return };
            for (project, url) in issues {
                // Those who follow ask as often as this, though not at the same time.
                let asked = kept.get(url).map(|kept| kept.asked);
                if asked.is_some_and(|asked| now.duration_since(asked) < READ_EVERY / 2) {
                    continue;
                }
                let state = kept.remove(url).and_then(|kept| kept.state);
                kept.insert(url.to_owned(), Kept { state, asked: now });
                due.entry(project.clone()).or_default().push(url.to_owned());
            }
            kept.retain(|_, kept| now.duration_since(kept.asked) < KEPT);
        }
        for (project, urls) in due {
            let states = self.clone();
            tokio::spawn(async move {
                let read = (states.0.read)(project, urls).await;
                states.keep(read);
            });
        }
    }

    fn keep(&self, read: HashMap<String, IssueState>) {
        let Some(mut kept) = self.kept() else { return };
        let mut changed = false;
        for (url, state) in read {
            if let Some(kept) = kept.get_mut(&url)
                && kept.state.as_ref() != Some(&state)
            {
                kept.state = Some(state);
                changed = true;
            }
        }
        drop(kept);
        if changed {
            self.0.changes.send_replace(());
        }
    }
}

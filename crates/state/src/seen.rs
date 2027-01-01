//! What the user sees of what servers have: which alerts show nothing new to them, and when
//! a server hears that they saw a thread.

use std::time::Instant;

use tern_connections::servers::{ServerKey, ServerRun, ServerThread};
use tern_notifications::About;
use tern_notifications::present::DismissToasts;
use tern_notifications::workflows::News;
use tern_protocol::ids::ThreadId;

use super::place::PlaceId;
use super::{Effect, Layer, Out, Request, State};

/// What a server has to tell the user. How it is told goes by what the window reads as it
/// does: which app is in front, what is muted and the mode.
#[derive(Debug, PartialEq, Eq)]
pub struct Tell {
    pub server: ServerKey,
    pub news: News,
    /// What of its alerts the main window shows, if that is the active one.
    pub on_screen: Vec<About>,
}

/// Names what an alert of `server` is about among every server's.
pub fn alert_key(server: &ServerKey, about: &About) -> String {
    match about {
        About::Thread(thread) => ServerThread::new(server.clone(), thread.clone()).key(),
        About::Run(run, need) => ServerRun::new(server.clone(), run.clone()).need_key(&need.key()),
    }
}

/// What on screen an alert can be about.
pub(super) enum OnView {
    Nothing,
    /// The run that is open on the page of the workflows, with all it needs.
    Run(ServerRun),
    /// The coordinator that is open there, which shows its workers, even the ones the
    /// thread list leaves out.
    Workers {
        server: ServerKey,
        coordinator: ThreadId,
    },
    Thread(ServerThread),
}

impl State {
    /// Whether the conversation of the thread on screen shows, or that there is none.
    fn shows_conversation(&self) -> bool {
        !self.covers_thread() && !self.is_open(Layer::Usage) && self.draft().is_none()
    }

    pub(super) fn on_view(&self) -> OnView {
        let Some((key, server)) = self.servers.active_key().zip(self.servers.active()) else {
            return OnView::Nothing;
        };
        if self.is_open(Layer::Settings) || self.is_open(Layer::Usage) {
            return OnView::Nothing;
        }
        if self.is_open(Layer::Workflows) {
            if let Some(run) = server.workflows().open_run() {
                return OnView::Run(ServerRun::new(key.clone(), run.id().clone()));
            }
            if let Some(graph) = server.coordination().open_graph() {
                return OnView::Workers {
                    server: key.clone(),
                    coordinator: graph.id().clone(),
                };
            }
        }
        match self.selected().filter(|_| self.shows_conversation()) {
            Some(thread) => OnView::Thread(ServerThread::new(key.clone(), thread.clone())),
            None => OnView::Nothing,
        }
    }

    /// The alerts about what is `on_view`, with the workers that its coordinator has now.
    fn alerts_about(&self, on_view: &OnView) -> Vec<DismissToasts> {
        match on_view {
            OnView::Nothing => Vec::new(),
            OnView::Run(run) => vec![DismissToasts::Run(run.key())],
            OnView::Workers {
                server: key,
                coordinator,
            } => {
                let server = self.servers.get(key);
                let mut graphs = server.iter().flat_map(|of| of.coordination().graphs());
                let graph = graphs.find(|graph| graph.id() == coordinator);
                let threads = graph.iter().flat_map(|graph| graph.threads());
                let keys = threads.map(|row| {
                    let thread = ServerThread::new(key.clone(), row.thread_id.clone());
                    DismissToasts::Alert(thread.key())
                });
                keys.collect()
            }
            OnView::Thread(thread) => vec![DismissToasts::Alert(thread.key())],
        }
    }

    /// The alerts about what is on screen, whether or not the window is the active one.
    pub fn alerts_on_screen(&self) -> Vec<DismissToasts> {
        self.alerts_about(&self.on_view())
    }

    /// Notes which alerts of `out` the user saw come up. An alert goes by where the window was
    /// before the input that brought it, with what is there after it: the user saw a thread
    /// end that was on screen until the same input opened the next.
    pub(super) fn note_on_screen(&self, before: &OnView, out: &mut Out) {
        for effect in &mut out.effects {
            let Effect::Tell(tell) = effect else {
                continue;
            };
            let seen = self.alerts_about(before);
            let abouts = tell.news.alerts.iter().map(|alert| &alert.about);
            let on_screen = abouts.filter(|about| {
                let key = alert_key(&tell.server, about);
                seen.iter().any(|alert| alert.matches(&key))
            });
            tell.on_screen = on_screen.cloned().collect();
        }
    }

    /// Where the user sees a thread now. They see none in a window that is not the active
    /// one.
    fn sees_at(&self) -> Option<PlaceId> {
        let sees = self.window.active() && self.shows_conversation();
        self.selected().filter(|_| sees).map(|_| self.place())
    }

    /// Whether the user came to see the thread on screen, or no longer does, since the last
    /// update of the window ended: a page over it went, or the window came to the front.
    /// What the window passes through meanwhile nobody saw.
    pub(super) fn visit_lags(&self) -> bool {
        self.sees_at() != self.on_screen.seen_at()
    }

    pub(super) fn follow_visit(&mut self, now: Instant, out: &mut Out) {
        self.on_screen.see_at(self.sees_at());
        self.visit(None, now, out);
    }

    /// Tells the server that the user sees the thread on screen, if they do, it lists that and
    /// there is something new to tell. `query` is what found the thread in the palette.
    pub(super) fn visit(&mut self, query: Option<String>, now: Instant, out: &mut Out) {
        if self.sees_at().is_none() {
            return;
        }
        let (Some(server), Some(on)) = (
            self.servers.active(),
            self.on_screen.place_mut().thread_mut(),
        ) else {
            return;
        };
        let mut rows = server.shell().threads.iter();
        let row = rows.find(|row| &row.id == on.id());
        if let Some(command) = row.and_then(|row| on.see(row, query, now)) {
            let (server, command) = (server.id(), Box::new(command));
            out.requests.push(Request::Dispatch { server, command });
        }
    }
}

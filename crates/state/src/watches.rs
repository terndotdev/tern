//! What a server streams only for as long as something in the window shows it.

use tern_core::Unique;
use tern_protocol::ids::ThreadId;
use tern_protocol::performance::Pressure;
use tern_protocol::thread_resources::Sample;

use super::{Out, Request, Server, State};

/// One stream, from when a server is asked for it until nothing shows what it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WatchId(Unique);

/// What a stream tells of.
#[derive(Debug, PartialEq, Eq)]
pub enum Watch {
    /// How much of the computer the agents of this thread use.
    Resources(ThreadId),
    /// How short the computer runs, which the sidebar warns of.
    Pressure,
}

/// What a stream said last, or `None` as it ends by itself.
pub enum Said {
    Resources(Option<Sample>),
    Pressure(Option<Pressure>),
}

/// What decides whether the thread panel shows besides whether it is open. The window tells
/// it, until the pages and the preferences are in the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelAround {
    /// Whether a page or the settings show in place of the thread.
    pub covered: bool,
    /// Whether the user has the panel show how much the thread uses.
    pub shows_resources: bool,
}

impl PanelAround {
    /// Nothing shows until the window says so.
    pub(super) const UNTOLD: Self = Self {
        covered: true,
        shows_resources: false,
    };
}

/// What the server on screen streams.
pub(super) struct Watches {
    resources: Option<(ThreadId, Stream<Sample>)>,
    pressure: Option<Stream<Pressure>>,
}

struct Stream<T> {
    id: WatchId,
    last: Option<T>,
}

impl<T> Stream<T> {
    fn new() -> Self {
        Self {
            id: WatchId(Unique::fresh()),
            last: None,
        }
    }

    /// Takes in what the stream with this `id` said, if that is this one.
    fn take(&mut self, id: WatchId, last: Option<T>) {
        if self.id == id {
            self.last = last;
        }
    }
}

impl Watches {
    pub(super) fn none() -> Self {
        Self {
            resources: None,
            pressure: None,
        }
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = WatchId> {
        let resources = self.resources.iter().map(|(_, stream)| stream.id);
        resources.chain(self.pressure.iter().map(|stream| stream.id))
    }

    /// Whether [`Self::follow`] has something to do.
    fn lag(&self, thread: Option<&ThreadId>) -> bool {
        self.pressure.is_none() || self.watched() != thread
    }

    fn watched(&self) -> Option<&ThreadId> {
        self.resources.as_ref().map(|(thread, _)| thread)
    }

    /// Watches what `thread` uses, or no thread, and the computer whatever shows. Gives
    /// what is to be asked for.
    fn follow(&mut self, thread: Option<ThreadId>) -> Vec<(WatchId, Watch)> {
        let mut asked = Vec::new();
        if self.watched() != thread.as_ref() {
            self.resources = thread.map(|thread| (thread, Stream::new()));
            let resources = self.resources.iter();
            asked.extend(resources.map(|(of, to)| (to.id, Watch::Resources(of.clone()))));
        }
        if self.pressure.is_none() {
            let stream = self.pressure.insert(Stream::new());
            asked.push((stream.id, Watch::Pressure));
        }
        asked
    }

    pub(super) fn take(&mut self, id: WatchId, said: Said) {
        match said {
            Said::Resources(sample) => {
                if let Some((_, stream)) = &mut self.resources {
                    stream.take(id, sample);
                }
            }
            Said::Pressure(pressure) => {
                if let Some(stream) = &mut self.pressure {
                    stream.take(id, pressure);
                }
            }
        }
    }
}

impl State {
    /// The thread whose use the thread panel shows.
    fn shows_resources_of(&self) -> Option<&ThreadId> {
        let PanelAround {
            covered,
            shows_resources,
        } = self.window.panel_around();
        // One that is gone is about to be left, and the panel shows nothing of it.
        let is_there = self.selected_thread().is_some() || self.unlisted_title().is_some();
        let shows = self.window.thread_panel_open() && !covered && shows_resources && is_there;
        self.selected().filter(|_| shows)
    }

    /// Whether the server on screen can be asked for a stream, which it can once it said on
    /// this connection what it can run.
    fn can_watch(&self) -> bool {
        self.servers.active().is_some_and(Server::is_configured)
    }

    /// Whether the server on screen streams something else than what shows, for which
    /// [`Input::UpdateEnded`](super::Input::UpdateEnded) is to come.
    pub fn watches_lag(&self) -> bool {
        let link = self.on_screen.on_link().filter(|_| self.can_watch());
        link.is_some_and(|link| link.watches().lag(self.shows_resources_of()))
    }

    pub(super) fn follow_watches(&mut self) -> Out {
        let mut out = Out::nothing();
        let thread = self.shows_resources_of().cloned();
        if self.can_watch()
            && let Some(link) = self.on_screen.on_link_mut()
        {
            let server = link.server();
            let asked = link.watches_mut().follow(thread).into_iter();
            out.requests
                .extend(asked.map(|(id, watch)| Request::Watch { server, id, watch }));
        }
        out
    }

    /// How much the agents of the thread on screen use, as the server said last, while the
    /// thread panel shows it.
    pub fn resources(&self) -> Option<&Sample> {
        let (thread, stream) = self.on_screen.on_link()?.watches().resources.as_ref()?;
        stream
            .last
            .as_ref()
            .filter(|_| self.selected() == Some(thread))
    }

    /// How short the computer of the server on screen runs, as that said last.
    pub fn pressure(&self) -> Option<&Pressure> {
        let stream = self.on_screen.on_link()?.watches().pressure.as_ref()?;
        stream.last.as_ref()
    }
}

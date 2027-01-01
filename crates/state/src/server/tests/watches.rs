//! What a server streams for as long as it shows, and what it said of that last.

use tern_protocol::ids::ThreadId;
use tern_protocol::performance::Pressure;
use tern_protocol::thread_resources::{Sample, Usage};

use super::super::super::{Said, Watch, WatchId};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn settings(open: bool) -> Input {
    Input::Pages(match open {
        true => PageChange::Open(Layer::Settings),
        false => PageChange::Close(Layer::Settings),
    })
}

fn uses(resident_bytes: u64) -> Option<Sample> {
    Some(Sample {
        dedicated: Some(Usage {
            resident_bytes,
            cpu_percent: None,
        }),
        shared: Vec::new(),
    })
}

/// The threads `a` and `b`.
fn two_threads() -> Value {
    let mut rows = rows("idle");
    let threads = rows["snapshot"]["threads"].as_array_mut().unwrap();
    let mut other = threads[0].clone();
    other["id"] = json!("b");
    threads.push(other);
    rows
}

/// A window on the thread `a` of a server that said what it can run, whose open thread
/// panel shows what the thread uses.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, two_threads());
    window.config(server, config());
    window.take(Input::Select(Some(id("a"))));
    window.take(Input::ThreadPanel { open: true });
    window.take(Input::ShowsResources(true));
    (window, server)
}

impl Window {
    /// What the update of the window that ends now asks for, by the server.
    fn ends_update(&mut self) -> Vec<(ServerId, WatchId, Watch)> {
        if !self.state.watches_lag() {
            return Vec::new();
        }
        let requests = self.update_ended().requests.into_iter();
        let asked = requests.filter_map(|request| match request {
            Request::Watch { server, id, watch } => Some((server, id, watch)),
            // The server on screen hears then as well that it has no browser tabs.
            Request::TellBrowsers { .. } => None,
            Request::Dispatch { .. }
            | Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
            | Request::CloseDevice { .. }
            | Request::CheckProvider { .. }
            | Request::CheckProviders { .. }
            | Request::FollowSetup { .. }
            | Request::FollowConversation { .. }
            | Request::FollowBeside { .. }
            | Request::CloseTerminal { .. }
            | Request::SearchMessages { .. }
            | Request::LoadAttachment { .. }
            | Request::Git { .. }
            | Request::Limits { .. }
            | Request::Accounts(_)
            | Request::ClaudeSetup { .. }
            | Request::Stash(_)
            | Request::WriteFile(_)
            | Request::Answer { .. }
            | Request::Send { .. }
            | Request::ReadFile { .. }
            | Request::SearchFiles { .. }
            | Request::StopSearch { .. }
            | Request::ReadArchive { .. }
            | Request::Workflows { .. } => panic!("only streams follow from it"),
        });
        let asked = asked.collect();
        assert!(!self.state.watches_lag(), "it is not asked again");
        asked
    }

    /// The stream of what a thread uses that the update asks for, with the thread.
    fn asks_resources(&mut self) -> Option<(WatchId, ThreadId)> {
        let mut asked = self.ends_update().into_iter();
        asked.find_map(|(_, stream, watch)| match watch {
            Watch::Resources(thread) => Some((stream, thread)),
            Watch::Pressure => None,
        })
    }

    fn goes_on(&self, stream: WatchId) -> bool {
        self.state.open().watches.contains(&stream)
    }

    fn said(&mut self, id: WatchId, said: Said) {
        self.take(Input::Watched { id, said });
    }
}

#[test]
fn a_server_is_asked_once_it_said_what_it_can_run() {
    let (mut window, server) = window();
    let asks = |window: &mut Window| {
        let asked = window.ends_update().into_iter();
        let watches = asked.map(|(of, _, watch)| {
            assert_eq!(of, server);
            watch
        });
        watches.collect::<Vec<_>>()
    };
    let both = [Watch::Resources(id("a")), Watch::Pressure];
    assert_eq!(asks(&mut window), both);
    // The next connection knows of neither.
    window.link(server, Link::Disconnected("gone".into()));
    assert!(window.state.open().watches.is_empty());
    assert_eq!(asks(&mut window), []);
    window.link(server, Link::Connected);
    assert_eq!(asks(&mut window), []);
    window.config(server, config());
    assert_eq!(asks(&mut window), both);
    // It can say so again.
    window.config(server, config());
    assert_eq!(asks(&mut window), []);
}

#[test]
fn a_thread_that_the_window_passes_through_is_not_asked_about() {
    let (mut window, _) = window();
    let (of_a, _) = window.asks_resources().unwrap();
    window.said(of_a, Said::Resources(uses(1)));
    // One that it comes back to within the update goes on, with what it said.
    for thread in [Some("b"), None, Some("a")] {
        window.take(Input::Select(thread.map(id)));
    }
    assert_eq!(window.asks_resources(), None);
    assert!(window.goes_on(of_a));
    assert_eq!(window.state.resources(), uses(1).as_ref());

    window.take(Input::Select(None));
    window.take(Input::Select(Some(id("b"))));
    // It is another thread's until the update ends, which nothing shows meanwhile.
    assert_eq!(window.state.resources(), None);
    let (of_b, thread) = window.asks_resources().unwrap();
    assert_eq!(thread, id("b"));
    assert!(!window.goes_on(of_a) && window.goes_on(of_b));
}

#[test]
fn what_a_thread_uses_is_streamed_while_the_panel_shows_it() {
    type Change = fn() -> Input;
    let hides: [(Change, Change); 4] = [
        (|| settings(true), || settings(false)),
        (
            || Input::ShowsResources(false),
            || Input::ShowsResources(true),
        ),
        (
            || Input::ThreadPanel { open: false },
            || Input::ThreadPanel { open: true },
        ),
        (|| new_thread("project"), || Input::Select(Some(id("a")))),
    ];
    let (mut window, server) = window();
    let mut stream = window.asks_resources().unwrap().0;
    for (hide, show) in hides {
        window.take(hide());
        assert_eq!(window.asks_resources(), None);
        assert!(!window.goes_on(stream));
        // How short the computer runs shows in the sidebar all the while.
        assert_eq!(window.state.open().watches.len(), 1);
        window.take(show());
        stream = window.asks_resources().unwrap().0;
    }
    // The server no longer lists the thread, which the window is about to leave.
    let mut others = two_threads();
    others["snapshot"]["threads"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    window.shell(server, others);
    assert_eq!(window.asks_resources(), None);
    assert!(!window.goes_on(stream));
}

#[test]
fn what_comes_late_or_for_another_stream_changes_nothing() {
    let (mut window, home) = window();
    let asked = window.ends_update();
    let [(_, resources, _), (_, pressure, _)] = asked[..] else {
        panic!("both are asked for");
    };
    let short = || Some(Pressure::default());
    window.said(resources, Said::Pressure(short()));
    window.said(pressure, Said::Resources(uses(1)));
    assert_eq!(window.state.pressure(), None);
    assert_eq!(window.state.resources(), None);
    window.said(pressure, Said::Pressure(short()));
    window.said(resources, Said::Resources(uses(1)));
    assert_eq!(window.state.pressure(), short().as_ref());
    assert_eq!(window.state.resources(), uses(1).as_ref());
    // One that ends by itself says nothing more.
    window.said(resources, Said::Resources(None));
    assert_eq!(window.state.resources(), None);

    // Another server has its own.
    window.follow(AWAY, "away");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    assert!(window.state.open().watches.is_empty());
    window.said(pressure, Said::Pressure(short()));
    assert_eq!(window.state.pressure(), None);
    // The first one said long ago what it can run, on the same connection.
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    window.said(pressure, Said::Pressure(short()));
    let asked = window.ends_update();
    assert!(matches!(asked[..], [(server, _, Watch::Pressure)] if server == home));
    assert_eq!(window.state.pressure(), None);
}

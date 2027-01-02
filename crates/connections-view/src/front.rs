//! `tern-server`, the server tern runs on this Mac: the route each followed
//! server's backend dials, starting the server for this Mac's entry and
//! starting it again when it stops, looking for the Node it needs, and the
//! setting that changes how it runs. What to do is decided in
//! `tern_connections::front`, and what the lack of Node does to the window in
//! `tern_connections::node_lock`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;
use tern_backend::Route;
use tern_connections::front::{self as decide, Front, Own, Plan, Situation};
use tern_connections::local_server::{self, Restarts};
use tern_connections::node::{self, Found, NoNode};
use tern_connections::node_lock;
use tern_connections::servers::ServerKey;
use tern_core::dirs;
use tokio::sync::{oneshot, watch};

use crate::host::Host;
use crate::prefs;
use crate::text::t;

/// The routes of the servers tern follows, and the server it runs.
#[derive(Default)]
pub struct FrontState {
    /// The Node setting as tern last acted on it.
    node_path: Option<Option<String>>,
    entries: HashMap<String, Entry>,
}

impl Global for FrontState {}

struct Entry {
    route: watch::Sender<Route>,
    front: Option<Front>,
    restarts: Restarts,
    /// Why the last look for Node found none to use. It stays while tern looks
    /// again, so the window changes only once tern knows better.
    no_node: Option<NoNode>,
    /// Whether a look for Node is under way, or waits for the server's next
    /// start.
    looking: bool,
    /// Starts the server, then waits for it to exit. Dropped, it stops
    /// waiting.
    _task: Option<Task<()>>,
}

/// The route the backend of the server at `origin` dials: tern's server for
/// this Mac's entry, otherwise the server's own address. It is decided off
/// the UI thread, and changes when tern's server starts again.
pub fn route<H: Host>(origin: &str, cx: &mut Context<H>) -> watch::Receiver<Route> {
    if !cx.has_global::<FrontState>() {
        cx.set_global(FrontState::default());
    }
    let node_path = prefs::get(cx).node_path;
    let state = cx.global_mut::<FrontState>();
    state.node_path.get_or_insert(node_path);
    if let Some(entry) = state.entries.get(origin) {
        let receiver = entry.route.subscribe();
        if entry.no_node.is_some() && !entry.looking {
            // Added again: Node may have come since tern last looked.
            decide_route(origin.to_owned(), Duration::ZERO, cx);
        }
        return receiver;
    }
    let (route, receiver) = watch::channel(Route::Deciding);
    state.entries.insert(
        origin.to_owned(),
        Entry {
            route,
            front: None,
            restarts: Restarts::default(),
            no_node: None,
            looking: false,
            _task: None,
        },
    );
    decide_route(origin.to_owned(), Duration::ZERO, cx);
    receiver
}

/// What tern knows of the server at `origin` when it opens a connection to it.
fn situation<'a>(origin: &'a str, cx: &App) -> Situation<'a> {
    Situation {
        overridden: std::env::var_os("TERN_SERVER").is_some(),
        origin,
        home_port: local_server::home_port(prefs::get(cx).local_port),
    }
}

/// Starts tern's server for the entry at `origin` when it is this Mac's,
/// after `delay`, and routes its backend.
fn decide_route<H: Host>(origin: String, delay: Duration, cx: &mut Context<H>) {
    let node_path = prefs::get(cx).node_path;
    let key = origin.clone();
    if decide::plan(&situation(&origin, cx)) == Plan::Direct {
        set_route(&key, Route::Direct, cx);
        return;
    }
    let task = cx.spawn(async move |this, cx| {
        if !delay.is_zero() {
            cx.background_executor().timer(delay).await;
        }
        let found = cx
            .background_executor()
            .spawn(async move { node::find(node_path.as_deref()) })
            .await;
        let Ok(Some(node)) = this.update(cx, |this, cx| looked(this, &key, found, cx)) else {
            return;
        };
        let (exits, exited) = oneshot::channel();
        let started = cx
            .background_executor()
            .spawn(async move { start_own(node, exits) })
            .await;
        let started_at = Instant::now();
        let ready = this.update(cx, |this, cx| match started {
            Ok((front, origin, token)) => {
                if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&key) {
                    entry.front = Some(front);
                }
                set_route(&key, Route::Own { origin, token }, cx);
                true
            }
            Err(reason) => {
                set_route(&key, Route::Down, cx);
                this.show_notice((t(cx).own_not_started)(&reason).into(), cx);
                cx.notify();
                false
            }
        });
        if !matches!(ready, Ok(true)) {
            return;
        }
        // Dropped with the task when tern stops the server itself.
        let Ok(status) = exited.await else {
            return;
        };
        let _ = this.update(cx, |this, cx| {
            set_route(&key, Route::Down, cx);
            let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&key) else {
                return;
            };
            entry.front = None;
            match entry.restarts.after_exit(started_at.elapsed()) {
                Some(wait) => decide_route(key, wait, cx),
                None => {
                    let log = decide::log_path()
                        .map(|log| dirs::shown(&log))
                        .unwrap_or_default();
                    this.show_notice((t(cx).own_stopped)(&status, &log).into(), cx);
                    cx.notify();
                }
            }
        });
    });
    if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&origin) {
        entry.looking = true;
        entry._task = Some(task);
    }
    cx.notify();
}

/// Takes in what a look for Node came to for the server at `origin`, and
/// returns the Node to start it with. Without one the server is down, and the
/// window locks unless tern follows another server, where a notice says why
/// this one is missing.
fn looked<H: Host>(
    this: &mut H,
    origin: &str,
    found: Result<Found, NoNode>,
    cx: &mut Context<H>,
) -> Option<PathBuf> {
    let (node, no_node) = match found {
        Ok(found) => (Some(found.path), None),
        Err(no_node) => (None, Some(no_node)),
    };
    let entry = cx.global_mut::<FrontState>().entries.get_mut(origin)?;
    entry.looking = false;
    let before = std::mem::replace(&mut entry.no_node, no_node.clone());
    if no_node.is_some() {
        set_route(origin, Route::Down, cx);
    }
    let locked = this.follow_node_lock(cx);
    if no_node.is_none() {
        this.withdraw_notice(&no_node_notice(cx), cx);
    } else if !locked && before != no_node {
        // Said once, not each time tern looks again in vain.
        this.show_notice(no_node_notice(cx), cx);
    }
    cx.notify();
    node
}

/// The notice of a server on this computer that has no Node to run with, while
/// another one keeps tern open.
pub fn no_node_notice(cx: &App) -> SharedString {
    let t = t(cx);
    (t.own_not_started)(t.own_no_node).into()
}

/// Why tern holds itself to its start screen, following the servers at
/// `followed`, or `None` while it does not.
pub fn node_lock<'a>(followed: impl Iterator<Item = &'a str>, cx: &App) -> Option<NoNode> {
    let state = cx.try_global::<FrontState>()?;
    let no_node = state.entries.values().find_map(|e| e.no_node.as_ref());
    let followed = followed.map(|origin| situation(origin, cx));
    node_lock::locks(no_node, followed).then(|| no_node.cloned())?
}

/// Whether tern looks for Node now.
pub fn is_looking(cx: &App) -> bool {
    cx.try_global::<FrontState>()
        .is_some_and(|state| state.entries.values().any(|entry| entry.looking))
}

/// Looks for Node again where there was none to use, such as after the user
/// installed it, and starts the server that waits for it. Does nothing while
/// tern has a Node or looks already.
pub fn look_again<H: Host>(this: &H, cx: &mut Context<H>) {
    let Some(state) = cx.try_global::<FrontState>() else {
        return;
    };
    let waiting: Vec<String> = state
        .entries
        .iter()
        .filter(|(_, entry)| entry.no_node.is_some() && !entry.looking)
        .map(|(origin, _)| origin.clone())
        .filter(|origin| this.follows(&ServerKey(origin.clone())))
        .collect();
    for origin in waiting {
        decide_route(origin, Duration::ZERO, cx);
    }
}

fn set_route(origin: &str, route: Route, cx: &mut App) {
    if let Some(entry) = cx.global::<FrontState>().entries.get(origin) {
        entry.route.send_replace(route);
    }
}

/// Starts tern's server on its folder, with `node` for the agents. Blocks.
fn start_own(
    node: PathBuf,
    exits: oneshot::Sender<String>,
) -> Result<(Front, String, String), String> {
    let exe = std::env::current_exe().map_err(|_| "tern's own path is unknown".to_owned())?;
    let binary =
        decide::binary_beside(&exe).ok_or_else(|| "tern's own path is unknown".to_owned())?;
    let own = Own {
        base_dir: decide::own_dir().ok_or_else(|| dirs::UNKNOWN.to_owned())?,
        node,
        bridge: decide::bridge_beside(&exe),
    };
    let log = decide::log_path().ok_or_else(|| dirs::UNKNOWN.to_owned())?;
    Front::start(&binary, &own, &log, move |status| {
        let _ = exits.send(status);
    })
}

/// Starts tern's server again when the Node setting changed.
pub fn front_settings_changed<H: Host>(cx: &mut Context<H>) {
    let node_path = prefs::get(cx).node_path;
    let Some(state) = cx.try_global::<FrontState>() else {
        return;
    };
    if state.node_path.as_ref() == Some(&node_path) {
        return;
    }
    let origins: Vec<String> = state.entries.keys().cloned().collect();
    cx.global_mut::<FrontState>().node_path = Some(node_path);
    let mut fronts = Vec::new();
    for origin in &origins {
        fronts.extend(stop(origin, cx));
        if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(origin) {
            entry.restarts = Restarts::default();
        }
    }
    // The server holds its folder's owner lock until it has stopped, so the
    // next one starts after.
    let stopped = cx
        .background_executor()
        .spawn(async move { fronts.into_iter().for_each(Front::stop) });
    cx.spawn(async move |this, cx| {
        stopped.await;
        let _ = this.update(cx, |_, cx| {
            for origin in origins {
                decide_route(origin, Duration::ZERO, cx);
            }
        });
    })
    .detach();
}

/// Takes the server out of the entry at `origin`, to stop.
fn stop(origin: &str, cx: &mut App) -> Option<Front> {
    let entry = cx.global_mut::<FrontState>().entries.get_mut(origin)?;
    entry._task = None;
    entry.front.take()
}

/// Stops tern's server as tern quits.
pub fn finish_fronts(cx: &mut App) {
    let Some(state) = cx.try_global::<FrontState>() else {
        return;
    };
    let origins: Vec<String> = state.entries.keys().cloned().collect();
    for origin in origins {
        if let Some(front) = stop(&origin, cx) {
            front.stop();
        }
    }
}

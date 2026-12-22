//! `tern-server`, the server tern runs on this Mac: the route each followed
//! server's backend dials, starting the server for this Mac's entry and
//! starting it again when it stops, and the setting that changes how it
//! runs. What to do is decided in `tern_connections::front`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::*;
use tern_backend::Route;
use tern_connections::front::{self as decide, Front, Own, Plan, Situation};
use tern_connections::local_server::{self, Restarts};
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
        return entry.route.subscribe();
    }
    let (route, receiver) = watch::channel(Route::Deciding);
    state.entries.insert(
        origin.to_owned(),
        Entry {
            route,
            front: None,
            restarts: Restarts::default(),
            _task: None,
        },
    );
    decide_route(origin.to_owned(), Duration::ZERO, cx);
    receiver
}

/// Starts tern's server for the entry at `origin` when it is this Mac's,
/// after `delay`, and routes its backend.
fn decide_route<H: Host>(origin: String, delay: Duration, cx: &mut Context<H>) {
    let situation_port = local_server::home_port(prefs::get(cx).local_port);
    let node_path = prefs::get(cx).node_path;
    let key = origin.clone();
    let plan = decide::plan(&Situation {
        overridden: std::env::var_os("TERN_SERVER").is_some(),
        origin: &origin,
        home_port: situation_port,
    });
    if plan == Plan::Direct {
        set_route(&key, Route::Direct, cx);
        return;
    }
    let task = cx.spawn(async move |this, cx| {
        if !delay.is_zero() {
            cx.background_executor().timer(delay).await;
        }
        let (exits, exited) = oneshot::channel();
        let no_node = this
            .update(cx, |_, cx| t(cx).own_no_node)
            .unwrap_or_default();
        let started = cx
            .background_executor()
            .spawn(async move { start_own(node_path, no_node, exits) })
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
                this.show_notice((t(cx).own_not_started)(&reason).into());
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
                    this.show_notice((t(cx).own_stopped)(&status, &log).into());
                    cx.notify();
                }
            }
        });
    });
    if let Some(entry) = cx.global_mut::<FrontState>().entries.get_mut(&origin) {
        entry._task = Some(task);
    }
}

fn set_route(origin: &str, route: Route, cx: &mut App) {
    if let Some(entry) = cx.global::<FrontState>().entries.get(origin) {
        entry.route.send_replace(route);
    }
}

/// Starts tern's server on its folder, with the Node the user chose or the
/// one found. Blocks.
fn start_own(
    node_path: Option<String>,
    no_node: &str,
    exits: oneshot::Sender<String>,
) -> Result<(Front, String, String), String> {
    let exe = std::env::current_exe().map_err(|_| "tern's own path is unknown".to_owned())?;
    let binary =
        decide::binary_beside(&exe).ok_or_else(|| "tern's own path is unknown".to_owned())?;
    let node = match node_path.as_deref() {
        Some(chosen) => tern_connections::node::chosen_path(chosen),
        None => tern_connections::node::locate(None),
    }
    .filter(|node| tern_connections::node::check(node).is_ok())
    .ok_or_else(|| no_node.to_owned())?;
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

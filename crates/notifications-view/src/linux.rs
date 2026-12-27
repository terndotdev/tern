//! Freedesktop banners and their actions on the session bus.

use std::collections::HashMap;
use std::future::pending;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use futures_util::{StreamExt, future::join_all};
use gpui_kit::{App, Global};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use zbus::fdo::DBusProxy;
use zbus::proxy::SignalStream;
use zbus::zvariant::Value;
use zbus::{Connection, Message, Proxy};

use crate::notify::{Click, DesktopDelivery, record_delivery};

mod launcher;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const TIMEOUT: Duration = Duration::from_secs(2);

struct Desktop {
    commands: UnboundedSender<Command>,
    badge: watch::Sender<usize>,
    live: HashMap<String, Weak<AtomicBool>>,
}

impl Global for Desktop {}

enum Reply {
    Accepted(String, Arc<AtomicBool>),
    Unavailable,
}

fn received(reply: Reply, cx: &mut App) {
    match reply {
        Reply::Accepted(key, live) => {
            // The visit or mute may have overtaken the Notify reply.
            if live.load(Ordering::Relaxed) {
                crate::notify::delivered(&key, cx);
            }
            record_delivery(DesktopDelivery::Accepted, cx);
        }
        Reply::Unavailable => record_delivery(DesktopDelivery::Unavailable, cx),
    }
}

pub(super) fn update_badge(count: usize, cx: &App) {
    if let Some(desktop) = cx.try_global::<Desktop>() {
        desktop.badge.send_replace(count);
    }
}

enum Command {
    Show {
        thread: String,
        live: Arc<AtomicBool>,
        title: &'static str,
        action_label: &'static str,
        body: String,
    },
    Prune,
}

pub(crate) struct Activation {
    live: Arc<AtomicBool>,
    pub(crate) token: Option<String>,
}

impl Activation {
    pub(crate) fn is_current(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }
}

pub(super) fn start(cx: &mut App) -> Option<UnboundedReceiver<Click>> {
    let (commands, rx) = mpsc::unbounded_channel();
    let (clicks, click_rx) = mpsc::unbounded_channel();
    let (badge, counts) = watch::channel(0);
    let (delivery, mut updates) = mpsc::unbounded_channel();
    let worker = std::thread::Builder::new()
        .name("tern-notifications".into())
        .spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(run(rx, clicks, delivery, counts)),
                Err(_) => {
                    let _ = delivery.send(Reply::Unavailable);
                }
            }
        });
    if worker.is_err() {
        record_delivery(DesktopDelivery::Unavailable, cx);
        return None;
    }
    cx.spawn(async move |cx| {
        while let Some(delivery) = updates.recv().await {
            cx.update(|cx| received(delivery, cx));
        }
    })
    .detach();
    cx.set_global(Desktop {
        commands,
        badge,
        live: HashMap::new(),
    });
    Some(click_rx)
}

pub(super) fn show(
    thread: String,
    title: &'static str,
    body: &str,
    action_label: &'static str,
    cx: &mut App,
) {
    if cx.try_global::<Desktop>().is_none() {
        record_delivery(DesktopDelivery::Unavailable, cx);
        return;
    }
    let desktop = cx.global_mut::<Desktop>();
    desktop.live.retain(|_, live| live.strong_count() > 0);
    let live = desktop.live.entry(thread.clone()).or_default();
    let live = live.upgrade().unwrap_or_else(|| {
        let current = Arc::new(AtomicBool::new(true));
        *live = Arc::downgrade(&current);
        current
    });
    let sent = desktop.commands.send(Command::Show {
        thread,
        live,
        title,
        action_label,
        body: body.to_owned(),
    });
    if sent.is_err() {
        record_delivery(DesktopDelivery::Unavailable, cx);
    }
}

pub(super) fn forget(gone: impl Fn(&str) -> bool, cx: &mut App) {
    if cx.try_global::<Desktop>().is_none() {
        return;
    }
    let desktop = cx.global_mut::<Desktop>();
    desktop.live.retain(|thread, live| {
        let Some(live) = live.upgrade() else {
            return false;
        };
        if gone(thread) {
            live.store(false, Ordering::Relaxed);
            false
        } else {
            true
        }
    });
    let _ = desktop.commands.send(Command::Prune);
}

struct Banner {
    thread: String,
    activation: Activation,
    actionable: bool,
}

struct Service {
    proxy: Proxy<'static>,
    signals: SignalStream<'static>,
    banners: HashMap<u32, Banner>,
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
    clicks: UnboundedSender<Click>,
    delivery: UnboundedSender<Reply>,
    counts: watch::Receiver<usize>,
) {
    let mut service = None;
    let mut counts = Some(counts);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Show { thread, live, title, action_label, body }) => {
                    let result = tokio::time::timeout(
                        TIMEOUT, show_banner(&mut service, &thread, &live, title, action_label, &body)
                    ).await;
                    match result {
                        Ok(Ok(Some(bus))) => {
                            if let Some(counts) = counts.take() {
                                launcher::start(bus, counts);
                            }
                            let _ = delivery.send(Reply::Accepted(thread, live));
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err(_)) | Err(_) => {
                            let _ = delivery.send(Reply::Unavailable);
                            tracing::debug!("Desktop notification unavailable");
                        }
                    }
                }
                Some(Command::Prune) => {
                    if let Some(service) = &mut service {
                        service.prune().await;
                    }
                }
                None => break,
            },
            signal = next_signal(&mut service) => match signal {
                Some(signal) => {
                    if let Some(service) = &mut service {
                        service.handle(signal, &clicks).await;
                    }
                }
                None => service = None,
            },
        }
    }
}

async fn next_signal(service: &mut Option<Service>) -> Option<Message> {
    match service {
        Some(service) => service.signals.next().await,
        None => pending().await,
    }
}

async fn show_banner(
    service: &mut Option<Service>,
    thread: &str,
    live: &Arc<AtomicBool>,
    title: &str,
    action_label: &str,
    body: &str,
) -> zbus::Result<Option<Connection>> {
    if !live.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let bus = match service {
        Some(service) => service.proxy.connection().clone(),
        None => Connection::session().await?,
    };
    // Use the well-known name to let D-Bus start the service. Bind both the
    // requests and signals to the responding owner, since notification IDs
    // can belong to a different thread after a daemon restart.
    let reply = bus
        .call_method(Some(SERVICE), PATH, Some(SERVICE), "GetCapabilities", &())
        .await?;
    let header = reply.header();
    let owner = header.sender().ok_or(zbus::Error::MissingField)?;
    if service
        .as_ref()
        .is_none_or(|service| service.proxy.destination().as_str() != owner.as_str())
    {
        let proxy = Proxy::new_owned(bus, owner.to_owned(), PATH, SERVICE).await?;
        let signals = proxy.receive_all_signals().await?;
        *service = Some(Service {
            proxy,
            signals,
            banners: HashMap::new(),
        });
    }

    let capabilities: Vec<String> = reply.body().deserialize()?;
    let supports = |feature| capabilities.iter().any(|cap| cap == feature);
    let actionable = supports("actions");
    let actions: &[&str] = if actionable {
        &["default", action_label]
    } else {
        &[]
    };
    let body = if supports("body-markup") {
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    } else {
        body.to_owned()
    };
    let Some(service) = service else {
        return Ok(None);
    };
    if !live.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let replaces = service
        .banners
        .iter()
        .find_map(|(&id, banner)| (banner.thread == thread).then_some(id))
        .unwrap_or(0);
    let hints = HashMap::from([("suppress-sound", Value::from(true))]);
    let id: u32 = service
        .proxy
        .call(
            "Notify",
            &("tern", replaces, "", title, body, actions, hints, -1_i32),
        )
        .await?;
    if id == 0 {
        return Ok(None);
    }
    service.banners.remove(&replaces);
    service.banners.insert(
        id,
        Banner {
            thread: thread.to_owned(),
            activation: Activation {
                live: live.clone(),
                token: None,
            },
            actionable,
        },
    );
    Ok(Some(service.proxy.connection().clone()))
}

impl Service {
    async fn handle(&mut self, signal: Message, clicks: &UnboundedSender<Click>) {
        let Some((id, click)) = clicked(&mut self.banners, signal) else {
            return;
        };
        // A daemon can release the well-known name while its connection
        // remains alive. A click from that owner must no longer open tern.
        let still_owns_service = async {
            let bus = DBusProxy::new(self.proxy.connection()).await?;
            let owner = bus.get_name_owner(SERVICE.try_into()?).await?;
            Ok::<_, zbus::Error>(owner.as_str() == self.proxy.destination().as_str())
        };
        if matches!(
            tokio::time::timeout(TIMEOUT, still_owns_service).await,
            Ok(Ok(true))
        ) {
            let _ = clicks.send(click);
        }
        close(&self.proxy, id).await;
    }

    async fn prune(&mut self) {
        let closed = self
            .banners
            .extract_if(|_, banner| !banner.activation.is_current())
            .map(|(id, _)| close(&self.proxy, id));
        join_all(closed).await;
    }
}

async fn close(proxy: &Proxy<'_>, id: u32) {
    let _ =
        tokio::time::timeout(TIMEOUT, proxy.call::<_, _, ()>("CloseNotification", &(id,))).await;
}

fn clicked(banners: &mut HashMap<u32, Banner>, signal: Message) -> Option<(u32, Click)> {
    match signal.header().member().map(|name| name.as_str()) {
        Some("ActivationToken") => {
            let (id, token) = signal.body().deserialize::<(u32, String)>().ok()?;
            let banner = banners.get_mut(&id).filter(|banner| banner.actionable)?;
            banner.activation.token = Some(token);
        }
        Some("ActionInvoked") => {
            let (id, "default") = signal.body().deserialize::<(u32, &str)>().ok()? else {
                return None;
            };
            let banner = banners.get(&id)?;
            if banner.actionable && banner.activation.is_current() {
                let banner = banners.remove(&id)?;
                return Some((
                    id,
                    Click {
                        key: banner.thread,
                        linux: banner.activation,
                    },
                ));
            }
        }
        Some("NotificationClosed") => {
            let (id, _) = signal.body().deserialize::<(u32, u32)>().ok()?;
            banners.remove(&id);
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn launcher_and_sidebar_follow_accepted_banners_even_after_expiry(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::notify;
        cx.update(|cx| {
            let (commands, _rx) = mpsc::unbounded_channel();
            let (badge, mut counts) = watch::channel(0);
            cx.set_global(Desktop {
                commands,
                badge,
                live: HashMap::new(),
            });
            let accepted = |key: &str, cx: &mut App| {
                // Nothing retains this banner after the delivery reply.
                received(
                    Reply::Accepted(key.into(), Arc::new(AtomicBool::new(true))),
                    cx,
                );
            };
            accepted("a#1", cx);
            assert_eq!(*counts.borrow_and_update(), 1);
            accepted("a#1", cx);
            assert!(counts.has_changed().unwrap());
            assert_eq!(*counts.borrow_and_update(), 1);
            accepted("b#1", cx);
            assert_eq!(*counts.borrow_and_update(), 2);
            received(Reply::Unavailable, cx);
            assert!(notify::unseen("a#1", cx));
            assert!(notify::unseen("b#1", cx));

            show("a#1".into(), "Title", "Body", "Open", cx);
            let pending = cx.global::<Desktop>().live["a#1"].upgrade().unwrap();
            notify::forget(|key| key == "a#1", cx);
            assert_eq!(*counts.borrow_and_update(), 1);
            received(Reply::Accepted("a#1".into(), pending), cx);
            assert!(!counts.has_changed().unwrap());
            assert!(!notify::unseen("a#1", cx));
            assert!(notify::unseen("b#1", cx));

            notify::seen(cx);
            assert_eq!(*counts.borrow_and_update(), 0);
            assert!(!notify::unseen("b#1", cx));
        });
    }

    fn banner(thread: &str, actionable: bool) -> Banner {
        Banner {
            thread: thread.into(),
            activation: Activation {
                live: Arc::new(AtomicBool::new(true)),
                token: None,
            },
            actionable,
        }
    }

    fn action(id: u32, name: &str) -> Message {
        Message::signal(PATH, SERVICE, "ActionInvoked")
            .unwrap()
            .build(&(id, name))
            .unwrap()
    }

    #[test]
    fn click_uses_the_right_server_and_consumes_the_action() {
        let mut banners = HashMap::from([
            (1, banner("ws://first#same-thread", true)),
            (2, banner("ws://second#same-thread", true)),
        ]);
        let token = Message::signal(PATH, SERVICE, "ActivationToken")
            .unwrap()
            .build(&(2u32, "compositor-token"))
            .unwrap();
        clicked(&mut banners, token);
        assert!(clicked(&mut banners, action(99, "default")).is_none());
        assert!(clicked(&mut banners, action(2, "other")).is_none());
        let (_, click) = clicked(&mut banners, action(2, "default")).unwrap();
        assert_eq!(click.key, "ws://second#same-thread");
        assert_eq!(click.linux.token.as_deref(), Some("compositor-token"));
        assert!(clicked(&mut banners, action(2, "default")).is_none());
        let (_, click) = clicked(&mut banners, action(1, "default")).unwrap();
        assert_eq!(click.key, "ws://first#same-thread");
        assert!(click.linux.token.is_none());
    }

    #[test]
    fn passive_closed_and_cleared_banners_cannot_open_threads() {
        let mut banners = HashMap::from([
            (1, banner("ws://server#passive", false)),
            (2, banner("ws://server#closed", true)),
            (3, banner("ws://server#cleared", true)),
        ]);
        let closed = Message::signal(PATH, SERVICE, "NotificationClosed")
            .unwrap()
            .build(&(2u32, 2u32))
            .unwrap();
        clicked(&mut banners, closed);
        banners[&3].activation.live.store(false, Ordering::Relaxed);
        for id in [1, 2, 3] {
            assert!(clicked(&mut banners, action(id, "default")).is_none());
        }
    }
}

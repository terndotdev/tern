//! LauncherEntry badges on desktops that advertise Unity's bus name.

use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use tokio::sync::watch;
use zbus::{Connection, fdo::DBusProxy, zvariant::Value};

const APP: &str = "application://io.github.terndotdev.tern.desktop";

pub(super) struct Launcher {
    // Keep the thread live after the banner expires. Only a focus or mode
    // change, mute or server removal marks it seen.
    unseen: HashMap<String, Arc<AtomicBool>>,
    updates: watch::Sender<usize>,
}

impl Launcher {
    pub(super) fn start(bus: Connection) -> Self {
        // A slow launcher must not delay banners or clicks. Keep only the
        // latest pending count, and send in order on the banner connection.
        let (updates, mut pending) = watch::channel(0);
        tokio::spawn(async move {
            while pending.changed().await.is_ok() {
                let count = *pending.borrow_and_update();
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), publish(&bus, count)).await;
            }
        });
        Self {
            unseen: HashMap::new(),
            updates,
        }
    }

    pub(super) fn delivered(&mut self, thread: String, live: Arc<AtomicBool>) {
        // Focus may have returned while Notify was in flight.
        if live.load(Ordering::Relaxed) {
            // A replacement launcher may never have received the previous count.
            self.unseen.insert(thread, live);
            self.updates.send_replace(self.unseen.len());
        }
    }

    pub(super) fn prune(&mut self) {
        let before = self.unseen.len();
        self.unseen.retain(|_, live| live.load(Ordering::Relaxed));
        if self.unseen.len() != before {
            self.updates.send_replace(self.unseen.len());
        }
    }
}

async fn publish(bus: &Connection, count: usize) -> zbus::Result<()> {
    let dbus = DBusProxy::new(bus).await?;
    if !dbus
        .name_has_owner("com.canonical.Unity".try_into()?)
        .await?
    {
        return Ok(());
    }
    let properties = properties(count);
    bus.emit_signal(
        None::<&str>,
        "/com/canonical/unity/launcherentry/tern",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        &(APP, properties),
    )
    .await
}

fn properties(count: usize) -> HashMap<&'static str, Value<'static>> {
    HashMap::from([
        ("count", Value::from(count as i64)),
        ("count-visible", Value::from(count != 0)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_live_threads_once_and_clears_even_after_banners_expire() {
        let (updates, mut counts) = watch::channel(0);
        let mut launcher = Launcher {
            unseen: HashMap::new(),
            updates,
        };
        let first = Arc::new(AtomicBool::new(true));
        let second = Arc::new(AtomicBool::new(true));
        launcher.delivered("a#1".into(), first.clone());
        assert_eq!(*counts.borrow_and_update(), 1);
        launcher.delivered("a#1".into(), first.clone());
        assert!(counts.has_changed().unwrap());
        assert_eq!(*counts.borrow_and_update(), 1);
        launcher.delivered("b#1".into(), second.clone());
        assert_eq!(*counts.borrow_and_update(), 2);

        first.store(false, Ordering::Relaxed);
        launcher.prune();
        assert_eq!(*counts.borrow_and_update(), 1);
        second.store(false, Ordering::Relaxed);
        launcher.prune();
        assert_eq!(*counts.borrow_and_update(), 0);

        // A late Notify reply after focus returned must not restore the badge.
        launcher.delivered("a#1".into(), first);
        launcher.prune();
        assert!(!counts.has_changed().unwrap());
    }

    #[test]
    fn launcher_receives_only_the_count_and_its_visibility() {
        for count in [0, 2] {
            let values = properties(count);
            assert_eq!(values.len(), 2);
            assert_eq!(values["count"], Value::I64(count as i64));
            assert_eq!(values["count-visible"], Value::Bool(count > 0));
        }
    }
}

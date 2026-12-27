//! LauncherEntry badges on desktops that advertise Unity's bus name.

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::watch;
use zbus::{Connection, fdo::DBusProxy, zvariant::Value};

const APP: &str = "application://io.github.terndotdev.tern.desktop";

pub(super) struct Launcher {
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
        Self { updates }
    }

    /// Sends `count` also when it is the last one again: a replacement
    /// launcher may never have received it.
    pub(super) fn show(&self, count: usize) {
        self.updates.send_replace(count);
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
    fn a_count_goes_out_again_for_a_launcher_that_started_anew() {
        let (updates, mut counts) = watch::channel(0);
        let launcher = Launcher { updates };
        for count in [1, 1, 0] {
            launcher.show(count);
            assert!(counts.has_changed().unwrap());
            assert_eq!(*counts.borrow_and_update(), count);
        }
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

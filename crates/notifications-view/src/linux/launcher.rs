//! LauncherEntry badges on desktops that advertise Unity's bus name.

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::watch;
use zbus::{Connection, fdo::DBusProxy, zvariant::Value};

const APP: &str = "application://io.github.terndotdev.tern.desktop";

/// A slow launcher must not delay banners or clicks. Keep only the
/// latest pending count, and send in order on the banner connection.
pub(super) fn start(bus: Connection, mut pending: watch::Receiver<usize>) {
    tokio::spawn(async move {
        while pending.changed().await.is_ok() {
            let count = *pending.borrow_and_update();
            let _ = tokio::time::timeout(Duration::from_millis(500), publish(&bus, count)).await;
        }
    });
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
    fn launcher_receives_only_the_count_and_its_visibility() {
        for count in [0, 2] {
            let values = properties(count);
            assert_eq!(values.len(), 2);
            assert_eq!(values["count"], Value::I64(count as i64));
            assert_eq!(values["count-visible"], Value::Bool(count > 0));
        }
    }
}

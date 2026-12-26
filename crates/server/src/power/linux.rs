//! The session portal routes the request to Plasma or GNOME. Ask only for
//! suspend (4), never idle (8), which would also affect blanking and locking.
//! A separate connection owns the request so cancellation also drops it.

use std::collections::HashMap;

use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const SUSPEND: u32 = 4;

pub(super) struct Native;

impl super::Power for Native {
    type Request = (Connection, OwnedObjectPath);

    async fn plugged_in(&self) -> Result<bool, &'static str> {
        let bus = Connection::system()
            .await
            .map_err(|_| "system bus unavailable")?;
        let power = zbus::Proxy::new(
            &bus,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower",
            "org.freedesktop.UPower",
        )
        .await
        .map_err(|_| "UPower unavailable")?;
        power
            .get_property::<bool>("OnBattery")
            .await
            .map(|battery| !battery)
            .map_err(|_| "UPower source unknown")
    }

    async fn acquire(&self) -> Result<Self::Request, &'static str> {
        let bus = Connection::session()
            .await
            .map_err(|_| "session bus unavailable")?;
        let options = HashMap::from([("reason", Value::from("tern agents are working"))]);
        let reply = bus
            .call_method(
                Some(DESKTOP),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Inhibit"),
                "Inhibit",
                &("", SUSPEND, options),
            )
            .await
            .map_err(|_| "desktop Inhibit portal unavailable")?;
        let path = reply
            .body()
            .deserialize()
            .map_err(|_| "invalid Inhibit portal response")?;
        Ok((bus, path))
    }

    fn valid(&self, (bus, _): &Self::Request) -> bool {
        !bus.is_closed()
    }

    async fn release(&self, (bus, path): Self::Request) {
        if bus
            .call_method(
                Some(DESKTOP),
                path,
                Some("org.freedesktop.portal.Request"),
                "Close",
                &(),
            )
            .await
            .is_err()
        {
            tracing::warn!(
                "Could not close the sleep request. Disconnecting from the desktop portal."
            );
        }
    }
}

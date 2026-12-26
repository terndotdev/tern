//! Plasma's portal can lose the application name for a standalone server.
//! Ask its policy agent directly, with the same sleep-only policy. Elsewhere
//! use the session portal. Neither request prevents blanking or locking.

use std::collections::HashMap;

use futures_util::{FutureExt, StreamExt};
use tokio::time::timeout;
use zbus::fdo::{DBusProxy, NameOwnerChangedStream};
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, Proxy};

const POWERDEVIL: &str = "org.kde.Solid.PowerManagement";
const INTERRUPT_SESSION: u32 = 1;
const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const SUSPEND: u32 = 4;

pub(super) struct Native;

pub(super) enum Request {
    Plasma {
        agent: Proxy<'static>,
        cookie: u32,
        changes: Box<NameOwnerChangedStream>,
    },
    Portal(Connection, OwnedObjectPath),
}

fn plasma(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("KDE"))
}

async fn inhibit_plasma() -> zbus::Result<Request> {
    // A dedicated connection also releases the inhibition on cancellation,
    // including a timeout after PowerDevil accepted it but before it replied.
    let bus = Connection::session().await?;
    let dbus = DBusProxy::new(&bus).await?;
    // Subscribe before resolving the owner. A restarted PowerDevil may reuse
    // the cookie, so only ever send ReleaseInhibition to the original owner.
    let changes = dbus
        .receive_name_owner_changed_with_args(&[(0, POWERDEVIL)])
        .await?;
    let owner = dbus.get_name_owner(POWERDEVIL.try_into()?).await?;
    let agent = Proxy::new(
        &bus,
        owner,
        "/org/kde/Solid/PowerManagement/PolicyAgent",
        "org.kde.Solid.PowerManagement.PolicyAgent",
    )
    .await?;
    let cookie = agent
        .call(
            "AddInhibition",
            &(INTERRUPT_SESSION, "tern", "Agents are working"),
        )
        .await?;
    Ok(Request::Plasma {
        agent,
        cookie,
        changes: Box::new(changes),
    })
}

impl super::Power for Native {
    type Request = Request;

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
        // Leave half of the policy's timeout for a fresh portal connection
        // if the KDE service is missing, denied or unresponsive.
        if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| plasma(&name))
            && let Ok(Ok(request)) = timeout(super::OS_TIMEOUT / 2, inhibit_plasma()).await
        {
            return Ok(request);
        }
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
        Ok(Request::Portal(bus, path))
    }

    fn valid(&self, request: &mut Request) -> bool {
        match request {
            Request::Plasma { agent, changes, .. } => {
                !agent.connection().is_closed() && changes.next().now_or_never().is_none()
            }
            Request::Portal(bus, _) => !bus.is_closed(),
        }
    }

    async fn release(&self, request: Request) {
        let result = match request {
            Request::Plasma { agent, cookie, .. } => {
                agent.call::<_, _, ()>("ReleaseInhibition", &cookie).await
            }
            Request::Portal(bus, path) => bus
                .call_method(
                    Some(DESKTOP),
                    path,
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                )
                .await
                .map(|_| ()),
        };
        if result.is_err() {
            tracing::warn!(
                "Could not close the sleep request. Disconnecting from the power service."
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_kde_sessions_try_powerdevil() {
        assert!(plasma("KDE"));
        assert!(plasma("vendor:kde"));
        assert!(!plasma("GNOME"));
        assert!(!plasma("NotKDE"));
        assert!(!plasma(""));
    }
}

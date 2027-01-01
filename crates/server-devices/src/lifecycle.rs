use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_protocol::device::DevicePlatform;
use tern_server_wire::time::format_iso;
use tokio::sync::OwnedMutexGuard;

use crate::host::{DeviceHost, HostResult, HostSummary, no_keyboard_language};
use crate::local::ios::Keyboards;
use crate::state::{BootingDevice, ListedDevice, Session, StateFeed};
use crate::{Device, DeviceService};

impl DeviceService {
    pub(crate) async fn open(
        &self,
        host_id: &str,
        device_id: &str,
        platform: DevicePlatform,
        thread_id: &str,
        boot: bool,
        workspace_root: Option<&str>,
    ) -> HostResult<Session> {
        let (summary, host) = self.host(host_id)?;
        let availability = host.platform_availability(platform).await?;
        if !availability.as_ref().is_some_and(|entry| entry.available) {
            let reason = availability
                .and_then(|entry| entry.reason)
                .unwrap_or_else(|| "Platform toolchain missing.".into());
            return Err(json!({
                "_tag": "DevicePlatformUnavailableError", "hostId": host_id,
                "platform": platform, "reason": reason,
            }));
        }
        self.ready(&summary, host.as_ref()).await?;
        self.refresh(&summary, host.as_ref()).await?;
        let mut device = self
            .find_device(host_id, device_id)
            .ok_or_else(|| not_found(host_id, device_id))?;
        host.prepare_open(&device).await?;
        if device.booted {
            host.attach(&device).await?;
        } else if boot {
            let opening = Booting::new(&self.state, host_id, &device, thread_id);
            let id = host.boot(&device, workspace_root).await?;
            drop(opening);
            self.refresh(&summary, host.as_ref()).await?;
            let state = self.state.snapshot();
            if state
                .host_statuses
                .get(host_id)
                .is_some_and(|entry| entry.incomplete_platforms.contains(&device.platform))
            {
                return Err(not_found(host_id, &id));
            }
            device = self
                .find_device(host_id, &id)
                .or_else(|| self.find_device(host_id, device_id))
                .ok_or_else(|| not_found(host_id, &id))?;
        }
        let session = Session {
            thread_id: thread_id.to_owned(),
            host_id: host_id.to_owned(),
            device_id: device.id,
            platform: device.platform,
            opened_at: format_iso(jiff::Timestamp::now()),
        };
        self.state.publish(|state| {
            state
                .sessions
                .retain(|existing| !same_session(existing, &session));
            state.sessions.push(session.clone());
        });
        Ok(session)
    }

    pub(crate) async fn close(
        &self,
        thread_id: &str,
        host_id: Option<&str>,
        device_id: Option<&str>,
        shutdown: bool,
    ) -> HostResult<()> {
        let sessions = self.state.snapshot().sessions;
        let closing: Vec<_> = sessions
            .iter()
            .filter(|session| {
                session.thread_id == thread_id
                    && host_id.is_none_or(|id| session.host_id == id)
                    && device_id.is_none_or(|id| session.device_id == id)
            })
            .collect();
        let ending: Vec<_> = if shutdown {
            sessions
                .iter()
                .filter(|session| closing.iter().any(|closed| same_device(closed, session)))
                .collect()
        } else {
            closing.clone()
        };
        for session in &ending {
            let (_, host) = self.host(&session.host_id)?;
            host.release(session).await?;
            self.remove_agent_launcher(session);
        }
        if shutdown {
            for session in &closing {
                let (_, host) = self.host(&session.host_id)?;
                self.power_off(
                    host.as_ref(),
                    &session.host_id,
                    &session.device_id,
                    session.platform,
                )
                .await?;
            }
        }
        self.state.publish(|state| {
            state
                .sessions
                .retain(|session| !ending.iter().any(|ended| same_session(ended, session)));
        });
        if shutdown {
            for session in closing {
                let (summary, host) = self.host(&session.host_id)?;
                self.refresh_after_shutdown(&summary, host.as_ref()).await;
            }
        }
        Ok(())
    }

    /// Thread archive/delete tries each claim, reporting the first error once all were tried.
    pub fn close_thread<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, HostResult<()>> {
        Box::pin(self.close_thread_inner(thread_id))
    }

    async fn close_thread_inner(&self, thread_id: &str) -> HostResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        let sessions = self.state.snapshot().sessions;
        let mut first = Ok(());
        for session in sessions
            .iter()
            .filter(|session| session.thread_id == thread_id)
        {
            let result = self
                .close(
                    thread_id,
                    Some(&session.host_id),
                    Some(&session.device_id),
                    false,
                )
                .await;
            first = first.and(result);
        }
        first
    }

    pub(crate) async fn shutdown(
        &self,
        host_id: &str,
        device_id: &str,
        platform: DevicePlatform,
    ) -> HostResult<()> {
        let (summary, host) = self.host(host_id)?;
        self.state.publish(|state| {
            state.sessions.retain(|session| {
                let keep = session.host_id != host_id || session.device_id != device_id;
                if !keep {
                    self.remove_agent_launcher(session);
                }
                keep
            });
        });
        self.ready(&summary, host.as_ref()).await?;
        self.power_off(host.as_ref(), host_id, device_id, platform)
            .await?;
        self.refresh_after_shutdown(&summary, host.as_ref()).await;
        Ok(())
    }

    async fn power_off(
        &self,
        host: &dyn DeviceHost,
        host_id: &str,
        device_id: &str,
        platform: DevicePlatform,
    ) -> HostResult<()> {
        host.shutdown(device_id, platform).await?;
        self.state.publish(|state| {
            for device in &mut state.devices {
                if device.host_id == host_id && device.device.id == device_id {
                    device.device.booted = false;
                }
            }
        });
        Ok(())
    }

    async fn refresh_after_shutdown(&self, summary: &HostSummary, host: &dyn DeviceHost) {
        if let Err(error) = self.refresh(summary, host).await {
            tracing::warn!(host = %summary.id, reason = ?error["reason"].as_str(), "device discovery unavailable after shutdown");
        }
    }

    fn find_device(&self, host_id: &str, device_id: &str) -> Option<Device> {
        self.state
            .snapshot()
            .devices
            .into_iter()
            .find(|device| device.host_id == host_id && device.device.id == device_id)
            .map(|device| device.device)
    }

    pub(crate) async fn detail(
        &self,
        host_id: &str,
        device_id: &str,
        action: Option<&Value>,
    ) -> HostResult<Value> {
        let (host, device) = self.resolve_device(host_id, device_id).await?;
        if let Some(action) = action {
            // It writes the state that setting the language reads and writes back.
            let _changing = if action["type"] == "setKeyboard" {
                Some(self.keyboards(host_id, &device.id).await)
            } else {
                None
            };
            host.action(&device, action).await?;
        }
        let detail = host.detail(&device).await?;
        Ok(json!({
            "hostId": host_id, "deviceId": device.id, "settings": detail.settings,
            "foregroundApp": detail.foreground_app, "readAt": format_iso(jiff::Timestamp::now()),
        }))
    }

    /// Has an iOS simulator type in `language`, and answers without its settings: the
    /// keys the user types wait for the answer, and reading them would double the wait.
    pub(crate) async fn set_keyboard_language(
        &self,
        host_id: &str,
        device_id: &str,
        language: &str,
    ) -> HostResult<Value> {
        let (host, device) = self.resolve_device(host_id, device_id).await?;
        if device.platform != DevicePlatform::Ios {
            return Err(no_keyboard_language(device.platform));
        }
        let mut known = self.keyboards(host_id, &device.id).await;
        host.set_keyboard_language(&device, language, &mut known)
            .await?;
        Ok(json!({ "hostId": host_id, "deviceId": device.id, "settings": {} }))
    }

    /// Waits for the change of the device's keyboard under way, and keeps the next one
    /// waiting until the guard goes.
    async fn keyboards(&self, host_id: &str, device_id: &str) -> OwnedMutexGuard<Keyboards> {
        let device = (host_id.to_owned(), device_id.to_owned());
        let keyboards = self
            .keyboards
            .lock()
            .await
            .entry(device)
            .or_default()
            .clone();
        keyboards.lock_owned().await
    }

    pub(crate) async fn resolve_device(
        &self,
        host_id: &str,
        device_id: &str,
    ) -> HostResult<(std::sync::Arc<dyn DeviceHost>, Device)> {
        let (summary, host) = self.host(host_id)?;
        self.ready(&summary, host.as_ref()).await?;
        let device = match self.find_device(host_id, device_id) {
            Some(device) => device,
            None => {
                self.refresh(&summary, host.as_ref()).await?;
                self.find_device(host_id, device_id)
                    .ok_or_else(|| not_found(host_id, device_id))?
            }
        };
        Ok((host, device))
    }
}

fn same_device(left: &Session, right: &Session) -> bool {
    left.host_id == right.host_id && left.device_id == right.device_id
}

pub(crate) fn same_session(left: &Session, right: &Session) -> bool {
    left.thread_id == right.thread_id && same_device(left, right)
}

fn not_found(host_id: &str, device_id: &str) -> Value {
    json!({ "_tag": "DeviceNotFoundError", "hostId": host_id, "deviceId": device_id })
}

/// Clears the boot marker even when a socket interrupts the boot request.
struct Booting<'a> {
    feed: &'a StateFeed,
    host_id: &'a str,
    device_id: &'a str,
}

impl<'a> Booting<'a> {
    fn new(feed: &'a StateFeed, host_id: &'a str, device: &'a Device, thread_id: &str) -> Self {
        feed.publish(|state| {
            state
                .booting_devices
                .get_or_insert_default()
                .push(BootingDevice {
                    thread_id: thread_id.to_owned(),
                    device: ListedDevice {
                        host_id: host_id.to_owned(),
                        device: device.clone(),
                    },
                });
        });
        Self {
            feed,
            host_id,
            device_id: &device.id,
        }
    }
}

impl Drop for Booting<'_> {
    fn drop(&mut self) {
        self.feed.publish(|state| {
            state
                .booting_devices
                .get_or_insert_default()
                .retain(|entry| {
                    entry.device.host_id != self.host_id || entry.device.device.id != self.device_id
                });
        });
    }
}

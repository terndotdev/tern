//! The devices the user opened from the device list, each on the thread
//! they opened it on. Closing such a device's tab closes it on the server,
//! as closing it means, while one an agent opened stays open there.

use tern_protocol::ids::ThreadId;

use crate::DeviceKey;

/// The devices the user opened, in the order they did.
#[derive(Debug, Default)]
pub struct UserDevices(Vec<(ThreadId, DeviceKey)>);

impl UserDevices {
    /// The user opened `device` on `thread`, which makes it the one picked
    /// there.
    pub fn open(&mut self, thread: &ThreadId, device: &DeviceKey) {
        self.0
            .retain(|(opened, key)| !(opened == thread && key == device));
        self.0.push((thread.clone(), device.clone()));
    }

    /// Whether the user opened `device` on `thread`.
    pub fn opened(&self, thread: &ThreadId, device: &str) -> bool {
        self.0
            .iter()
            .any(|(opened, key)| opened == thread && key.device_id == device)
    }

    /// The device the user picked last on `thread`, if any.
    pub fn picked(&self, thread: &ThreadId) -> Option<&DeviceKey> {
        self.0
            .iter()
            .rev()
            .find(|(opened, _)| opened == thread)
            .map(|(_, key)| key)
    }

    /// Forgets that the user opened `device` on `thread`.
    pub fn forget(&mut self, thread: &ThreadId, device: &str) {
        self.0
            .retain(|(opened, key)| !(opened == thread && key.device_id == device));
    }

    /// Takes `device` out if the user opened it on `thread`, with the thread
    /// and the host it is on.
    pub fn take(&mut self, thread: &ThreadId, device: &str) -> Option<(ThreadId, DeviceKey)> {
        let at = self
            .0
            .iter()
            .position(|(opened, key)| opened == thread && key.device_id == device)?;
        Some(self.0.remove(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(device: &str) -> DeviceKey {
        DeviceKey {
            host_id: "local".into(),
            device_id: device.into(),
        }
    }

    #[test]
    fn the_device_opened_last_on_a_thread_is_the_one_picked_there() {
        let (a, b) = (ThreadId("a".into()), ThreadId("b".into()));
        let mut devices = UserDevices::default();
        devices.open(&a, &key("phone"));
        devices.open(&a, &key("tablet"));
        devices.open(&b, &key("watch"));
        assert_eq!(devices.picked(&a), Some(&key("tablet")));
        // Opening one again picks it again.
        devices.open(&a, &key("phone"));
        assert_eq!(devices.picked(&a), Some(&key("phone")));
        devices.forget(&a, "phone");
        assert_eq!(devices.picked(&a), Some(&key("tablet")));
        assert!(!devices.opened(&b, "tablet"));
        assert_eq!(devices.take(&b, "watch"), Some((b.clone(), key("watch"))));
        assert_eq!(devices.take(&b, "watch"), None);
        assert_eq!(devices.picked(&b), None);
    }
}

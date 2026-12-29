//! The devices the user opened from the device list, each on the thread
//! they opened it on. Closing such a device's tab closes it on the server,
//! as closing it means, while one an agent opened stays open there.

use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;

use crate::DeviceKey;
use crate::seat::Identity;

#[derive(Debug)]
struct Opened {
    thread: ThreadId,
    device: DeviceKey,
    identity: Identity,
}

/// The devices the user opened, in the order they did.
#[derive(Debug, Default)]
pub struct UserDevices(Vec<Opened>);

impl UserDevices {
    /// The user opened `device` on `thread`, which makes it the one picked
    /// there.
    pub fn open(&mut self, thread: &ThreadId, device: &DeviceKey) {
        self.forget(thread, device);
        self.0.push(Opened {
            thread: thread.clone(),
            device: device.clone(),
            identity: Identity::default(),
        });
    }

    /// Whether the user opened `device` on `thread`.
    pub fn opened(&self, thread: &ThreadId, device: &DeviceKey) -> bool {
        self.0
            .iter()
            .any(|opened| opened.thread == *thread && opened.device == *device)
    }

    /// The device the user picked last on `thread`, if any.
    pub fn picked(&self, thread: &ThreadId) -> Option<&DeviceKey> {
        self.0
            .iter()
            .rev()
            .find(|opened| opened.thread == *thread)
            .map(|opened| &opened.device)
    }

    /// Takes in what a server says of its devices. An emulator that restarted
    /// can be open on its thread with another id, and is the user's still.
    pub fn follow(&mut self, state: &DeviceServiceState) {
        for opened in &mut self.0 {
            // Another server knows nothing of the thread, and may have another
            // device by this id.
            let is_threads = crate::open_on(state, &opened.thread).next().is_some();
            if is_threads
                && let Some(device) = opened
                    .identity
                    .open_on(&opened.device, &opened.thread, state)
            {
                opened.device = device;
            }
        }
    }

    /// Forgets that the user opened `device` on `thread`, and says whether
    /// they had.
    pub fn forget(&mut self, thread: &ThreadId, device: &DeviceKey) -> bool {
        let before = self.0.len();
        self.0
            .retain(|opened| !(opened.thread == *thread && opened.device == *device));
        self.0.len() < before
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
        assert!(devices.forget(&a, &key("phone")));
        assert_eq!(devices.picked(&a), Some(&key("tablet")));
        assert!(!devices.opened(&b, &key("tablet")));
        assert!(devices.forget(&b, &key("watch")));
        assert!(!devices.forget(&b, &key("watch")));
        assert_eq!(devices.picked(&b), None);
    }
}

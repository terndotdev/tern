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

/// The devices the user opened.
#[derive(Debug, Default)]
pub struct UserDevices(Vec<Opened>);

impl UserDevices {
    /// The user opened `device` on `thread`.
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
    use tern_protocol::device::DevicePlatform;

    use super::*;
    use crate::testing::fakes::{key, state, thread};

    #[test]
    fn a_device_is_the_users_on_the_thread_they_opened_it_on() {
        let other = ThreadId("other".into());
        let mut devices = UserDevices::default();
        devices.open(&thread(), &key("phone"));
        devices.open(&thread(), &key("tablet"));
        assert!(devices.opened(&thread(), &key("phone")));
        assert!(!devices.opened(&other, &key("phone")));
        assert!(devices.forget(&thread(), &key("phone")));
        assert!(!devices.forget(&thread(), &key("phone")));
        assert!(!devices.opened(&thread(), &key("phone")));
        assert!(devices.opened(&thread(), &key("tablet")));
    }

    #[test]
    fn an_emulator_with_another_id_is_the_users_still() {
        let running = |id| state(DevicePlatform::Android, &[(id, "Pixel")], &[id]);
        let mut devices = UserDevices::default();
        devices.open(&thread(), &key("emulator-5554"));
        devices.follow(&running("emulator-5554"));
        devices.follow(&state(DevicePlatform::Android, &[("Pixel", "Pixel")], &[]));
        assert!(devices.opened(&thread(), &key("emulator-5554")));
        devices.follow(&running("emulator-5556"));
        assert!(devices.opened(&thread(), &key("emulator-5556")));
        assert!(!devices.opened(&thread(), &key("emulator-5554")));
    }
}

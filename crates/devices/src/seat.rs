//! What tern keeps for a device that closes and comes back. The user floats
//! a device, opens it in a window of its own or closes it, and an agent may
//! then turn it off and on, or close it and open it again. A [`Seat`] knows
//! the device when it is back, so it is where the user left it.

use std::time::Duration;

use tern_core::Unique;
use tern_protocol::device::{DevicePlatform, DeviceServiceState};
use tern_protocol::ids::ThreadId;

use crate::DeviceKey;

/// How long a place goes on showing a device that closed, in case it
/// restarts. An agent opens it again in its next call, which first lists the
/// devices: 5 to 15 seconds together. From then on the server says that the
/// device starts, and tern waits as long as that takes, since an emulator can
/// need minutes. A longer wait would only leave a device that closed for good
/// over the conversation for longer.
pub const RESTART_WAIT: Duration = Duration::from_secs(20);

/// Whether the device of a place on a thread is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The thread has it open.
    Open,
    /// It closed and may restart, until this wait ends.
    Waiting(Unique),
    /// The server starts it for the thread again.
    Starting,
    /// It did not come back. Its place shows nothing, and is still its own
    /// should it come back later.
    Gone,
}

/// The device of a place on a thread, as tern knows it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    standing: Standing,
    /// An emulator's name. Its id says only where it runs now, so it can
    /// come back with another one, or another emulator with this one.
    emulator: Option<String>,
}

impl Default for Seat {
    /// The seat of a device that is open.
    fn default() -> Self {
        Self {
            standing: Standing::Open,
            emulator: None,
        }
    }
}

impl Seat {
    pub fn is_open(&self) -> bool {
        self.standing == Standing::Open
    }

    /// Whether the device is there or on its way, so its place is not free
    /// for another.
    pub fn is_taken(&self) -> bool {
        matches!(self.standing, Standing::Open | Standing::Starting)
    }

    /// Whether the place shows the device, or the last of it while it may
    /// restart.
    pub fn shows(&self) -> bool {
        self.standing != Standing::Gone
    }

    /// Whether the place shows the last of a device that may restart.
    pub fn is_waiting(&self) -> bool {
        self.shows() && !self.is_open()
    }

    /// Takes in what the server says of `device` on `thread`. One that came
    /// back with another id puts it in `device`. Answers the wait that began,
    /// for [`Self::give_up`] once [`RESTART_WAIT`] is over.
    pub fn follow(
        &mut self,
        device: &mut DeviceKey,
        thread: &ThreadId,
        state: &DeviceServiceState,
    ) -> Option<Unique> {
        if self.emulator.is_none() {
            self.emulator = emulator_name(state, device);
        }
        let back = state
            .sessions
            .iter()
            .filter(|session| &session.thread_id == thread)
            .map(DeviceKey::of_session)
            .find(|open| self.knows(device, open, emulator_name(state, open).as_deref()));
        if let Some(back) = back {
            *device = back;
            self.standing = Standing::Open;
            return None;
        }
        let starting = state.booting_devices.iter().any(|starting| {
            let key = DeviceKey {
                host_id: starting.host_id.clone(),
                device_id: starting.id.clone(),
            };
            let emulator =
                (starting.platform == DevicePlatform::Android).then_some(&*starting.name);
            &starting.thread_id == thread && self.knows(device, &key, emulator)
        });
        let can_come_back = state.devices.iter().any(|listed| {
            let key = DeviceKey::of(listed);
            let emulator = emulator_name(state, &key);
            self.knows(device, &key, emulator.as_deref())
        });
        self.standing = match self.standing {
            Standing::Gone => Standing::Gone,
            _ if starting => Standing::Starting,
            _ if !can_come_back => Standing::Gone,
            waiting @ Standing::Waiting(_) => waiting,
            // The server is done starting a device a moment before the thread
            // has it open, so this waits too.
            Standing::Open | Standing::Starting => {
                let wait = Unique::fresh();
                self.standing = Standing::Waiting(wait);
                return Some(wait);
            }
        };
        None
    }

    /// Ends `wait`, and says whether the device was still waited for.
    pub fn give_up(&mut self, wait: Unique) -> bool {
        let ended = self.standing == Standing::Waiting(wait);
        if ended {
            self.standing = Standing::Gone;
        }
        ended
    }

    /// Whether `other`, an emulator of the name given if it is one, is the
    /// seat's `device`.
    fn knows(&self, device: &DeviceKey, other: &DeviceKey, emulator: Option<&str>) -> bool {
        match (self.emulator.as_deref(), emulator) {
            (Some(own), Some(other_name)) => device.host_id == other.host_id && own == other_name,
            _ => device == other,
        }
    }
}

/// The name of the emulator `device`, if it is one the server lists.
fn emulator_name(state: &DeviceServiceState, device: &DeviceKey) -> Option<String> {
    state
        .devices
        .iter()
        .find(|listed| &DeviceKey::of(listed) == device)
        .filter(|listed| listed.platform == DevicePlatform::Android && !listed.physical)
        .map(|listed| listed.name.clone())
}

#[cfg(test)]
mod tests;

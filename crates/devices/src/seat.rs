//! What tern keeps for a device that closes and comes back. The user floats
//! a device, opens it in a window of its own or closes it, and an agent may
//! then turn it off and on, or close it and open it again. A [`Seat`] knows
//! the device when it is back, so it is where the user left it.

use std::time::Duration;

use tern_core::Instant;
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
    /// It closed and may restart, until then.
    Waiting(Instant),
    /// The server starts it for the thread again.
    Starting,
    /// It did not come back. Its place shows nothing, and is still its own
    /// should it come back later.
    Gone,
}

/// What tells a device from others once it is back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Identity {
    /// An emulator's name. Its id says only where it runs now, so it can
    /// come back with another one, or another emulator with this one.
    emulator: Option<String>,
}

impl Identity {
    /// Finds `device` among those `thread` has open, by the id it has now.
    pub(crate) fn open_on(
        &mut self,
        device: &DeviceKey,
        thread: &ThreadId,
        state: &DeviceServiceState,
    ) -> Option<DeviceKey> {
        if self.emulator.is_none() {
            self.emulator = emulator_name(state, device);
        }
        crate::open_on(state, thread)
            .map(DeviceKey::of_session)
            .find(|open| self.is(device, open, emulator_name(state, open).as_deref()))
    }

    /// Whether `other`, an emulator of the name given if it is one, is
    /// `device`.
    fn is(&self, device: &DeviceKey, other: &DeviceKey, emulator: Option<&str>) -> bool {
        match (self.emulator.as_deref(), emulator) {
            (Some(own), Some(other_name)) => device.host_id == other.host_id && own == other_name,
            _ => device == other,
        }
    }
}

/// The device of a place on a thread, as tern knows it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    standing: Standing,
    identity: Identity,
}

impl Default for Seat {
    /// The seat of a device that is open.
    fn default() -> Self {
        Self {
            standing: Standing::Open,
            identity: Identity::default(),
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

    /// What tells its device from others.
    pub(crate) fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Whether the place shows the last of a device that may restart.
    pub fn is_waiting(&self) -> bool {
        self.shows() && !self.is_open()
    }

    /// Takes in what the server says of `device` on `thread`. One that came
    /// back with another id puts it in `device`. One that closed is waited for
    /// from `now` on, for [`RESTART_WAIT`].
    pub fn follow(
        &mut self,
        device: &mut DeviceKey,
        thread: &ThreadId,
        state: &DeviceServiceState,
        now: Instant,
    ) {
        if let Some(back) = self.identity.open_on(device, thread, state) {
            *device = back;
            self.standing = Standing::Open;
            return;
        }
        let starting = state.booting_devices.iter().any(|starting| {
            let key = DeviceKey {
                host_id: starting.host_id.clone(),
                device_id: starting.id.clone(),
            };
            let emulator =
                (starting.platform == DevicePlatform::Android).then_some(&*starting.name);
            &starting.thread_id == thread && self.identity.is(device, &key, emulator)
        });
        let can_come_back = state.devices.iter().any(|listed| {
            let key = DeviceKey::of(listed);
            let emulator = emulator_name(state, &key);
            self.identity.is(device, &key, emulator.as_deref())
        });
        self.standing = match self.standing {
            Standing::Gone => Standing::Gone,
            _ if starting => Standing::Starting,
            _ if !can_come_back => Standing::Gone,
            waiting @ Standing::Waiting(_) => waiting,
            // The server is done starting a device a moment before the thread
            // has it open, so this waits too.
            Standing::Open | Standing::Starting => Standing::Waiting(now + RESTART_WAIT),
        };
    }

    /// When the wait for the device is over, while there is one that ends.
    pub fn waits_until(&self) -> Option<Instant> {
        match self.standing {
            Standing::Waiting(until) => Some(until),
            Standing::Open | Standing::Starting | Standing::Gone => None,
        }
    }

    /// Ends the wait that is over by `now`, and says whether there was one.
    pub fn end_wait(&mut self, now: Instant) -> bool {
        let ends = self.waits_until().is_some_and(|until| until <= now);
        if ends {
            self.standing = Standing::Gone;
        }
        ends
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

//! How much memory tern takes, and how much this computer has left.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// The memory tern held at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub at: Timestamp,
    /// The process's resident memory, in bytes.
    pub resident: u64,
}

/// One look at the process and the computer, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub resident: u64,
    pub available: u64,
    pub total: u64,
}

impl Reading {
    /// Whether the system was about to end programs for their memory: hardly
    /// any was left, or tern alone held most of it.
    pub fn is_low(self) -> bool {
        self.total > 0 && (self.available < self.total / 20 || self.resident > self.total / 2)
    }
}

/// Reads the memory. Made once, since setting it up costs more than reading.
pub(crate) struct Meter(System);

impl Meter {
    /// `None` when the system does not say, as in a tight sandbox.
    pub fn new() -> Option<Self> {
        System::new().ok().map(Self)
    }

    pub fn read(&mut self) -> Option<Reading> {
        self.0.refresh_memory();
        Some(Reading {
            resident: self.resident()?,
            available: self.0.available_memory(),
            total: self.0.total_memory(),
        })
    }

    pub fn resident(&mut self) -> Option<u64> {
        let pid = Pid::from_u32(std::process::id());
        self.0.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory().without_tasks(),
        );
        Some(self.0.process(pid)?.memory())
    }
}

/// `bytes` as a report writes them: "412 MB", "1.2 GB".
pub(crate) fn written(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    let mb = bytes as f64 / MB;
    if mb < 1024. {
        format!("{mb:.0} MB")
    } else {
        format!("{:.1} GB", mb / 1024.)
    }
}

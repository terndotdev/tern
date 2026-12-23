//! How much memory a process uses, as the system's own monitor counts it.
//!
//! Resident memory is a poor answer: it holds the clean pages of every file and
//! library a process maps, which the system takes back when it needs them, and
//! on macOS it leaves out what is compressed or belongs to the GPU. So each OS
//! has a number of its own for what a process costs, and its monitor shows that
//! one. The app and the server read it here, so their rows compare with each
//! other and with the monitor.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    pub fn footprint(_: u32) -> Option<u64> {
        None
    }
}

/// The bytes of memory process `pid` uses, or `resident`, its resident memory,
/// when the system does not say.
pub fn used(pid: u32, resident: u64) -> u64 {
    // A running process always has memory of its own, so none is no answer:
    // Windows before the September 2023 update leaves the field empty, and Linux
    // counts a small process's pages late.
    platform::footprint(pid)
        .filter(|&bytes| bytes > 0)
        .unwrap_or(resident)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    const MB: usize = 1024 * 1024;

    #[test]
    fn memory_a_process_writes_to_counts_as_its_own() {
        let pid = std::process::id();
        let before = platform::footprint(pid).unwrap();
        let written = std::hint::black_box(vec![1u8; 64 * MB]);
        let after = platform::footprint(pid).unwrap();
        assert!(
            after >= before + 48 * MB as u64,
            "{} bytes written took it from {before} to {after}",
            written.len()
        );
        assert_eq!(used(pid, 0) / (32 * MB as u64), after / (32 * MB as u64));
    }

    #[test]
    fn another_process_of_the_user_can_be_read() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        let mut child = command.stdout(Stdio::null()).spawn().unwrap();
        let footprint = platform::footprint(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(footprint.is_some());
    }

    #[test]
    fn a_process_that_cannot_be_read_keeps_its_resident_memory() {
        // Above the highest process ID of every OS.
        assert_eq!(used(i32::MAX as u32, 42), 42);
    }
}

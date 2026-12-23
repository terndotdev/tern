//! What the asset code asks of the OS about a file besides which one it is
//! ([`tern_server_files::access`]): its times, a read at an offset, and who may read a new one.

use std::fs::{File, Metadata, OpenOptions};
use std::io;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};

    /// Nanoseconds since the Unix epoch from seconds and their nanoseconds.
    fn nanos(seconds: i64, nanoseconds: i64) -> i128 {
        i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds)
    }

    /// The modification time in nanoseconds since the epoch.
    pub fn modified_ns(info: &Metadata) -> i128 {
        nanos(info.mtime(), info.mtime_nsec())
    }

    /// The status change time in nanoseconds since the epoch.
    pub fn changed_ns(info: &Metadata) -> i128 {
        nanos(info.ctime(), info.ctime_nsec())
    }

    pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        file.read_at(buffer, offset)
    }

    /// A new file anyone may read and only the user may write: mode 0644.
    pub fn new_shared_file(options: &mut OpenOptions) -> &mut OpenOptions {
        options.mode(0o644)
    }
}
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::{FileExt, MetadataExt};

    /// From 1601, where Windows counts from, to the epoch.
    const EPOCH_NS: i128 = 11_644_473_600_000_000_000;

    /// The modification time in nanoseconds since the epoch, which Windows keeps to 100 ns.
    pub fn modified_ns(info: &Metadata) -> i128 {
        i128::from(info.last_write_time()) * 100 - EPOCH_NS
    }

    /// Stable Rust reads no status change time on Windows; the last write stands in.
    pub fn changed_ns(info: &Metadata) -> i128 {
        modified_ns(info)
    }

    pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        file.seek_read(buffer, offset)
    }

    /// Windows has no file modes: a new file takes its folder's access list.
    pub fn new_shared_file(options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }
}
#[cfg(windows)]
pub use windows::*;

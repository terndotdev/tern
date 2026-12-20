//! What the asset code asks of the OS about a file: its identity and times,
//! a read at an offset, and opens that refuse a link or never wait on a FIFO.

use std::fs::{File, Metadata, OpenOptions};
use std::io;

/// Nanoseconds since the Unix epoch from seconds and their nanoseconds.
fn nanos(seconds: i64, nanoseconds: i64) -> i128 {
    i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds)
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};

    /// The device and inode, which name a file wherever it is linked.
    pub fn identity(info: &Metadata) -> (u64, u64) {
        (info.dev(), info.ino())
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

    /// Opens a media file without following a link and without blocking on a FIFO.
    pub fn open_media(path: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(
                rustix::fs::OFlags::NOFOLLOW.bits() as i32
                    | rustix::fs::OFlags::NONBLOCK.bits() as i32,
            )
            .open(path)
    }

    /// A new file anyone may read and only the user may write: mode 0644.
    pub fn new_shared_file(options: &mut OpenOptions) -> &mut OpenOptions {
        options.mode(0o644)
    }
}
#[cfg(unix)]
pub use unix::*;

/// What opening a media file says on Windows.
pub const MEDIA_NOT_ON_WINDOWS: &str =
    "Showing files from this computer in a thread is not available on Windows yet.";

// Windows names no file by an inode in stable Rust, and its paths are not the
// POSIX ones this code resolves, so media files are refused there (#1219).
// The times come from the last write, which Windows keeps to 100 ns.
#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::FileExt;
    use std::time::UNIX_EPOCH;

    pub fn identity(_info: &Metadata) -> (u64, u64) {
        (0, 0)
    }

    pub fn modified_ns(info: &Metadata) -> i128 {
        info.modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| {
                nanos(since.as_secs() as i64, i64::from(since.subsec_nanos()))
            })
    }

    /// Windows keeps no status change time; the last write stands in.
    pub fn changed_ns(info: &Metadata) -> i128 {
        modified_ns(info)
    }

    pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        file.seek_read(buffer, offset)
    }

    pub fn open_media(_path: &str) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            MEDIA_NOT_ON_WINDOWS,
        ))
    }

    /// Windows has no file modes: a new file takes its folder's access list.
    pub fn new_shared_file(options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }
}
#[cfg(windows)]
pub use windows::*;

//! What reading files asks of the OS: opens that never wait on a FIFO or
//! follow a link, the free space of a folder's volume, and the libuv code name of an OS
//! error.

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    /// A non-blocking open, so a FIFO cannot hang before stat rejects it.
    pub fn open_for_reading(path: &str) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(path)
    }

    /// Opens a file without following a link at its last name or waiting on a pipe.
    pub fn open_no_follow(path: &Path) -> io::Result<File> {
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags.bits() as i32)
            .open(path)
    }

    /// The bytes free to this user and in all on `path`'s volume.
    pub fn volume_space(path: &str) -> Option<(f64, f64)> {
        rustix::fs::statfs(path).ok().map(|stats| {
            (
                stats.f_bavail as f64 * stats.f_bsize as f64,
                stats.f_blocks as f64 * stats.f_bsize as f64,
            )
        })
    }

    /// libuv's code name for an errno.
    pub fn error_name(raw: i32) -> &'static str {
        use rustix::io::Errno as E;
        match E::from_raw_os_error(raw) {
            E::ACCESS => "EACCES",
            E::PERM => "EPERM",
            E::NOENT => "ENOENT",
            E::NOTDIR => "ENOTDIR",
            E::ISDIR => "EISDIR",
            E::LOOP => "ELOOP",
            E::NAMETOOLONG => "ENAMETOOLONG",
            E::IO => "EIO",
            E::MFILE => "EMFILE",
            E::NFILE => "ENFILE",
            E::BUSY => "EBUSY",
            E::INVAL => "EINVAL",
            E::TIMEDOUT => "ETIMEDOUT",
            E::AGAIN => "EAGAIN",
            E::NXIO => "ENXIO",
            E::NODEV => "ENODEV",
            E::BADF => "EBADF",
            E::EXIST => "EEXIST",
            E::ROFS => "EROFS",
            E::NOMEM => "ENOMEM",
            E::FBIG => "EFBIG",
            E::OVERFLOW => "EOVERFLOW",
            E::NOSPC => "ENOSPC",
            E::CANCELED => "ECANCELED",
            E::NOTCONN => "ENOTCONN",
            _ => "UNKNOWN",
        }
    }
}
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    /// Opens a link itself instead of what it points to.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    /// Windows has no FIFOs among files (its pipes live under `\\.\pipe`),
    /// so a plain open never waits.
    pub fn open_for_reading(path: &str) -> io::Result<File> {
        File::open(path)
    }

    /// Opens a file without following a link at its last name: the link
    /// itself is opened and refused. Windows has no FIFOs among files.
    pub fn open_no_follow(path: &Path) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if file.metadata()?.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a link", path.display()),
            ));
        }
        Ok(file)
    }

    /// The bytes free to this user and in all on `path`'s volume.
    pub fn volume_space(path: &str) -> Option<(f64, f64)> {
        let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
        let volumes: Vec<_> = disks
            .iter()
            .map(|disk| {
                (
                    disk.mount_point().to_string_lossy().into_owned(),
                    disk.available_space() as f64,
                    disk.total_space() as f64,
                )
            })
            .collect();
        let path = tern_server_paths::canonicalize(path)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_owned());
        super::volume_of(&path, &volumes)
    }

    /// libuv's code name for a Windows error, as `uv_translate_sys_error`
    /// gives it for the errors reading files meets.
    pub fn error_name(raw: i32) -> &'static str {
        match raw {
            2 | 3 | 15 | 123 | 161 | 1392 => "ENOENT",
            4 => "EMFILE",
            5 | 1314 => "EPERM",
            6 => "EBADF",
            8 | 14 => "ENOMEM",
            19 => "EROFS",
            21 | 1167 => "EIO",
            32 | 33 => "EBUSY",
            80 | 183 => "EEXIST",
            87 => "EINVAL",
            112 => "ENOSPC",
            206 => "ENAMETOOLONG",
            223 => "EFBIG",
            267 => "ENOTDIR",
            336 => "EISDIR",
            995 => "ECANCELED",
            998 => "EACCES",
            1117 => "EIO",
            1460 => "ETIMEDOUT",
            1921 => "ELOOP",
            _ => "UNKNOWN",
        }
    }
}
#[cfg(windows)]
pub use windows::*;

/// The space on the volume that holds `path`: the one with the longest
/// mount point it starts with, letters in any case, as Windows compares
/// them. Each volume is its mount point, its free bytes and its total.
#[cfg(any(windows, test))]
fn volume_of(path: &str, volumes: &[(String, f64, f64)]) -> Option<(f64, f64)> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path).to_lowercase();
    volumes
        .iter()
        .filter(|(mount, ..)| {
            let mount = mount.strip_prefix(r"\\?\").unwrap_or(mount).to_lowercase();
            !mount.is_empty() && path.starts_with(&mount)
        })
        .max_by_key(|(mount, ..)| mount.len())
        .map(|&(_, free, total)| (free, total))
}

/// What libuv says an error code means.
pub fn error_description(name: &str) -> &'static str {
    match name {
        "EACCES" => "permission denied",
        "EPERM" => "operation not permitted",
        "ENOENT" => "no such file or directory",
        "ENOTDIR" => "not a directory",
        "EISDIR" => "illegal operation on a directory",
        "ELOOP" => "too many symbolic links encountered",
        "ENAMETOOLONG" => "name too long",
        "EIO" => "i/o error",
        "EMFILE" => "too many open files",
        "ENFILE" => "file table overflow",
        "EBUSY" => "resource busy or locked",
        "EINVAL" => "invalid argument",
        "ETIMEDOUT" => "connection timed out",
        "EAGAIN" => "resource temporarily unavailable",
        "ENXIO" => "no such device or address",
        "ENODEV" => "no such device",
        "EBADF" => "bad file descriptor",
        "EEXIST" => "file already exists",
        "EROFS" => "read-only file system",
        "ENOMEM" => "not enough memory",
        "EFBIG" => "file too large",
        "EOVERFLOW" => "value too large for defined data type",
        "ENOSPC" => "no space left on device",
        "ECANCELED" => "operation canceled",
        "ENOTCONN" => "socket is not connected",
        _ => "unknown error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_counts_against_the_deepest_volume_it_sits_on_in_any_case() {
        let volumes = [
            (r"C:\".to_owned(), 1.0, 10.0),
            (r"C:\Mounts\Data\".to_owned(), 2.0, 20.0),
            (r"D:\".to_owned(), 3.0, 30.0),
        ];
        assert_eq!(volume_of(r"c:\users\jo", &volumes), Some((1.0, 10.0)));
        assert_eq!(
            volume_of(r"\\?\C:\Mounts\Data\프로젝트 폴더", &volumes),
            Some((2.0, 20.0))
        );
        assert_eq!(volume_of(r"D:\Work", &volumes), Some((3.0, 30.0)));
        assert_eq!(volume_of(r"E:\Work", &volumes), None);
    }

    #[test]
    fn a_missing_path_reads_as_enoent_on_every_os() {
        let missing = std::env::temp_dir().join("tern-no-such-folder").join("x");
        let raw = std::fs::read_dir(missing)
            .unwrap_err()
            .raw_os_error()
            .unwrap();
        assert_eq!(error_name(raw), "ENOENT");
        assert_eq!(error_description("ENOENT"), "no such file or directory");
    }
}

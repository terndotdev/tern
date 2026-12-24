//! Junctions, which the standard library reads but does not make. The server
//! makes its own (`tern-server-paths`), since it shares no code with the app.
// Turning a folder into a junction goes through a control code of the file
// system's. The one block below says what keeps it sound.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

/// Makes `link` a junction to the folder at `target`, an absolute path on a
/// drive of this computer.
pub(super) fn make(target: &Path, link: &Path) -> io::Result<()> {
    // The file system follows the path as it is written, and knows no `/` or
    // `..`, which Windows' own functions take.
    let data = reparse_data(&std::path::absolute(target)?)?;
    std::fs::create_dir(link)?;
    let made = set(link, &data);
    if made.is_err() {
        let _ = std::fs::remove_dir(link);
    }
    made
}

/// A `REPARSE_DATA_BUFFER` for a mount point: the path the file system
/// follows, then the one a person reads.
fn reparse_data(target: &Path) -> io::Result<Vec<u8>> {
    let written: Vec<u16> = target.as_os_str().encode_wide().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let path = written.strip_prefix(&*verbatim).unwrap_or(&written);
    let followed: Vec<u16> = r"\??\".encode_utf16().chain(path.iter().copied()).collect();
    let too_long = || io::Error::new(io::ErrorKind::InvalidFilename, "The path is too long.");
    let bytes = |units: usize| u16::try_from(units * 2).map_err(|_| too_long());

    let names = [
        // Where each name starts after the lengths, and its length without
        // the zero that ends it.
        0,
        bytes(followed.len())?,
        bytes(followed.len() + 1)?,
        bytes(path.len())?,
    ];
    let after_header = bytes(names.len() + followed.len() + 1 + path.len() + 1)?;
    let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    let units = [after_header, 0]
        .into_iter()
        .chain(names)
        .chain(followed)
        .chain([0])
        .chain(path.iter().copied())
        .chain([0]);
    data.extend(units.flat_map(u16::to_le_bytes));
    if data.len() > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
        return Err(too_long());
    }
    Ok(data)
}

fn set(folder: &Path, data: &[u8]) -> io::Result<()> {
    let folder = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)?;
    let length = u32::try_from(data.len()).map_err(io::Error::other)?;
    let mut returned = 0;
    // SAFETY: the handle stays open and `data` and `returned` stay borrowed
    // for the whole call, which is not overlapped. `length` is `data`'s, and
    // the call writes no output but `returned`.
    let done = unsafe {
        DeviceIoControl(
            folder.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            length,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        )
    };
    if done == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

//! Verify compressed bytes before unpacking. A verified package still goes
//! through strict path and entry checks before it can reach a staging directory.
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use aws_lc_rs::digest::{Context, SHA256};
use flate2::read::GzDecoder;

use super::{Error, Release};

const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const MAX_UNPACKED: u64 = 2 * MAX_ARCHIVE;
const MAX_ENTRIES: usize = 10_000;
const MAX_PAX_MTIME: usize = 64;

pub(super) fn archive_limit(release: &Release) -> u64 {
    release
        .archive_bytes()
        .unwrap_or(MAX_ARCHIVE)
        .min(MAX_ARCHIVE)
}

pub(super) fn verified(mut source: File, temp: &Path, release: &Release) -> Result<File, Error> {
    let cap = archive_limit(release);
    let mut output = tempfile::tempfile_in(temp)?;
    let mut hash = Context::new(&SHA256);
    let mut received = 0;
    let mut buf = vec![0; 128 * 1024];
    loop {
        let size = source.read(&mut buf)?;
        if size == 0 {
            break;
        }
        received += size as u64;
        if received > cap {
            return Err(Error::Integrity);
        }
        let bytes = &buf[..size];
        hash.update(bytes);
        output.write_all(bytes)?;
    }
    let digest: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if release
        .archive_bytes()
        .is_some_and(|expected| expected != received)
        || digest != release.sha256()
    {
        return Err(Error::Integrity);
    }
    output.rewind()?;
    Ok(output)
}

pub(super) fn extract(file: File, directory: &Path) -> Result<(), Error> {
    let mut archive = tar::Archive::new(GzDecoder::new(file));
    let mut total = 0u64;
    let mut pending_mtime = false;
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        let size = entry.size();
        total = total.checked_add(size).ok_or(Error::Archive)?;
        if index >= MAX_ENTRIES || total > MAX_UNPACKED {
            return Err(Error::Archive);
        }
        let kind = entry.header().entry_type();
        // Keep the raw iterator so PAX cannot override any header fields.
        if kind.is_pax_local_extensions() {
            if pending_mtime {
                return Err(Error::Archive);
            }
            read_pax_mtime(entry)?;
            pending_mtime = true;
            continue;
        }
        let relative = safe_path(entry.path_bytes().as_ref())?;
        let path = directory.join(relative);
        if kind.is_dir() && size == 0 {
            fs::create_dir_all(path)?;
        } else if kind.is_file() {
            let parent = path.parent().ok_or(Error::Archive)?;
            fs::create_dir_all(parent)?;
            let mut output = File::options().write(true).create_new(true).open(path)?;
            if std::io::copy(&mut entry, &mut output)? != size {
                return Err(Error::Archive);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = entry.header().mode()?;
                output.set_permissions(fs::Permissions::from_mode(0o600 | (mode & 0o111)))?;
            }
        } else {
            return Err(Error::Archive);
        }
        pending_mtime = false;
    }
    if pending_mtime {
        return Err(Error::Archive);
    }
    Ok(())
}

fn read_pax_mtime(mut entry: tar::Entry<'_, impl Read>) -> Result<(), Error> {
    let mut buffer = [0; MAX_PAX_MTIME];
    let size = usize::try_from(entry.size()).map_err(|_| Error::Archive)?;
    let record = buffer.get_mut(..size).ok_or(Error::Archive)?;
    entry.read_exact(record).map_err(|_| Error::Archive)?;
    let record = std::str::from_utf8(record).map_err(|_| Error::Archive)?;

    let (length, field) = record.split_once(' ').ok_or(Error::Archive)?;
    if length.starts_with('0') || !decimal_digits(length) || length.parse() != Ok(size) {
        return Err(Error::Archive);
    }
    let timestamp = field
        .strip_prefix("mtime=")
        .and_then(|value| value.strip_suffix('\n'))
        .ok_or(Error::Archive)?;
    let valid = match timestamp.split_once('.') {
        Some((seconds, fraction)) => decimal_digits(seconds) && decimal_digits(fraction),
        None => decimal_digits(timestamp),
    };
    if !valid {
        return Err(Error::Archive);
    }
    Ok(())
}

fn decimal_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn safe_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Archive)?;
    let path = text.strip_suffix('/').unwrap_or(text);
    let mut relative = PathBuf::new();
    for part in path.split('/') {
        if matches!(part, "" | "." | "..")
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
        {
            return Err(Error::Archive);
        }
        relative.push(part);
    }
    Ok(relative)
}

#[cfg(test)]
mod tests;

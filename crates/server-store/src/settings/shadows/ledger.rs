//! The private directory is the initialization marker. Publish it with a
//! complete empty ledger before the first reservation. Once published, a
//! missing ledger is damage, never permission to start a fresh one.

use super::{Row, reserved, sha256_hex, valid_name};
use crate::file_lock::FileLock;
use crate::secrets;
use rustix::fs::{Mode, OFlags, open, openat};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const NAME: &str = "instances";
const FILE: &str = "instances.bin";

fn directory(path: &Path) -> PathBuf {
    path.with_file_name("codex-shadows")
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn exists(dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(info) if info.is_dir() && info.mode() & 0o077 == 0 => Ok(true),
        Ok(_) => Err(invalid()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn lock(path: &Path, create: bool) -> io::Result<FileLock> {
    let dir = directory(path);
    if !exists(&dir)? {
        // The runtime must put homes under this separate root. Never adopt
        // orphaned homes after a partial restore of the server state.
        if !create
            || !matches!(fs::symlink_metadata(path.with_file_name("codex-shadow-homes")),
            Err(e) if e.kind() == ErrorKind::NotFound)
        {
            return Err(invalid());
        }
        let parent = dir.parent().ok_or_else(invalid)?;
        fs::create_dir_all(parent)?;
        let stage = parent.join(format!(".codex-shadows-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&stage)?;
        let result = (|| {
            write(&stage, &[])?;
            File::open(&stage)?.sync_all()?;
            fs::rename(&stage, &dir)?;
            File::open(parent)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(stage.join(FILE));
            let _ = fs::remove_dir(stage);
            result?;
        }
    }
    Ok(FileLock::exclusive(open_directory(&dir)?)?)
}

pub(super) fn load(path: &Path) -> io::Result<Vec<Row>> {
    let dir = directory(path);
    if !exists(&dir)? {
        return Ok(Vec::new());
    }
    read(&open_directory(&dir)?)
}

fn open_directory(dir: &Path) -> io::Result<File> {
    let handle = File::from(open(
        dir,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let info = handle.metadata()?;
    if info.uid() != rustix::process::geteuid().as_raw() || info.mode() & 0o077 != 0 {
        return Err(invalid());
    }
    Ok(handle)
}

pub(super) fn read(dir: &File) -> io::Result<Vec<Row>> {
    let mut file = File::from(openat(
        dir,
        FILE,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let info = file.metadata()?;
    if info.uid() != rustix::process::geteuid().as_raw()
        || !info.is_file()
        || info.nlink() != 1
        || info.mode() & 0o077 != 0
    {
        return Err(invalid());
    }
    let mut data = String::new();
    file.read_to_string(&mut data)?;
    let (digest, body) = data.split_once('\n').ok_or_else(invalid)?;
    if sha256_hex(body.as_bytes()) != digest {
        return Err(invalid());
    }
    let rows: Vec<Row> = serde_json::from_str(body).map_err(|_| invalid())?;
    let mut ids = HashSet::new();
    let mut intents = HashSet::new();
    for row in &rows {
        if !reserved(&row.id)
            || !ids.insert(&row.id)
            || !intents.insert(&row.intent)
            || row.intent.len() != 64
            || !row.intent.bytes().all(|b| b.is_ascii_hexdigit())
            || row.name.as_deref().is_some_and(|name| !valid_name(name))
        {
            return Err(invalid());
        }
    }
    Ok(rows)
}

fn write(dir: &Path, rows: &[Row]) -> io::Result<()> {
    let body = serde_json::to_string(rows).map_err(|_| invalid())?;
    let data = format!("{}\n{body}", sha256_hex(body.as_bytes()));
    secrets::set(dir, NAME, data.as_bytes())
}

pub(super) fn save(path: &Path, rows: &[Row], handle: &File) -> io::Result<()> {
    let dir = directory(path);
    let held = handle.metadata()?;
    let current = fs::symlink_metadata(&dir)?;
    if (held.dev(), held.ino()) != (current.dev(), current.ino()) {
        return Err(invalid());
    }
    write(&dir, rows)?;
    handle.sync_all()
}

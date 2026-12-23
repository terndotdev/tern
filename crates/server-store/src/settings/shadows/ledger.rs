//! The private directory is the initialization marker. Publish it with a
//! complete empty ledger before the first reservation. Once published, a
//! missing ledger is damage, never permission to start a fresh one.

use super::files::{self, Folder, invalid};
use super::{Row, reserved, sha256_hex, valid_name};
use crate::file_lock::FileLock;
use crate::secrets;
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind, Read};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use tern_server_paths::access;

const NAME: &str = "instances";
const FILE: &str = "instances.bin";

fn directory(path: &Path) -> PathBuf {
    path.with_file_name("codex-shadows")
}

/// The records' folder, which no other program that locks it can change.
pub(super) struct Ledger {
    folder: Folder,
    _lock: FileLock,
}

impl Deref for Ledger {
    type Target = Folder;

    fn deref(&self) -> &Folder {
        &self.folder
    }
}

fn open(dir: &Path) -> io::Result<Option<Folder>> {
    match Folder::open(dir) {
        Ok(folder) => folder.require_private().map(|()| Some(folder)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn lock(path: &Path, create: bool) -> io::Result<Ledger> {
    let dir = directory(path);
    if open(&dir)?.is_none() {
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
        access::make_private(&stage)?;
        let result = (|| {
            write(&stage, &[])?;
            files::sync(&stage)?;
            fs::rename(&stage, &dir)?;
            files::sync(parent)
        })();
        if result.is_err() {
            let _ = fs::remove_file(stage.join(FILE));
            let _ = fs::remove_dir(stage);
            result?;
        }
    }
    let folder = open(&dir)?.ok_or(ErrorKind::NotFound)?;
    let lock = folder.lock()?;
    Ok(Ledger {
        folder,
        _lock: lock,
    })
}

pub(super) fn load(path: &Path) -> io::Result<Vec<Row>> {
    match open(&directory(path))? {
        Some(folder) => read(&folder),
        None => Ok(Vec::new()),
    }
}

pub(super) fn read(dir: &Folder) -> io::Result<Vec<Row>> {
    let mut data = String::new();
    dir.private_file(FILE)?.read_to_string(&mut data)?;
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

pub(super) fn save(path: &Path, rows: &[Row], held: &Ledger) -> io::Result<()> {
    let dir = directory(path);
    files::require(held.identity()? == access::identity_at(&dir)?)?;
    write(&dir, rows)?;
    held.sync()
}

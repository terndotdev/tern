//! A reservation starts without a home. Only the local login helper may issue
//! one. Publish a random directory name after recording its identity so an
//! interrupted rename is recoverable without adopting an existing home.
//!
//! Older readers reject the whole ledger once a binding exists. They can
//! still update ordinary settings, but cannot list or mutate reservations.
//! Moving or restoring the server tree may invalidate bindings. Never rebuild
//! a missing bound directory at the same path, even when it looks empty.

use super::{Row, Settings, conflict, ledger, reserved, sha256_hex};
use crate::file_lock::FileLock;
use rustix::fs::{Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

mod registration;
#[cfg(test)]
mod tests;

const HOMES: &str = "codex-shadow-homes";
const MARKER: &str = ".tern-home";

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    generation: Uuid,
    identity: String,
    ready: bool,
}

/// Holds a per-home lock. Keep it for the lifetime of the child process.
/// Never send this server-local path to a client.
pub struct CodexShadowHome {
    settings: PathBuf,
    id: String,
    path: PathBuf,
    directory: File,
    marker: FileLock,
    login_base: Option<File>,
}

impl CodexShadowHome {
    /// Prepare an existing server's reservation from its local login helper.
    /// The operator must supply the absolute server base. Opening Settings
    /// here would run startup migrations before we even checked the ID.
    pub fn prepare_for_login(base_dir: &Path, id: &str) -> Result<Self, Value> {
        Self::login(base_dir, id).map_err(|_| conflict())
    }

    fn login(base_dir: &Path, id: &str) -> io::Result<Self> {
        require(reserved(id))?;
        let base = login_base(base_dir)?;
        let settings = base_dir.join("userdata/settings.json");
        let mut home = acquire(&settings, id, true)?;
        same(&base, &login_base(base_dir)?)?;
        home.login_base = Some(base);
        Ok(home)
    }

    /// The canonical CODEX_HOME for this lease.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Recheck immediately before launch and after it. An open descriptor
    /// pins the inode, not the name a subprocess will resolve. This assumes
    /// a trusted server OS account and trusted ancestors of its data root.
    pub fn revalidate(&self) -> Result<(), Value> {
        self.check().map(|_| ()).map_err(|_| conflict())
    }

    fn check(&self) -> io::Result<State> {
        if let Some(base) = &self.login_base {
            let parent = self
                .settings
                .parent()
                .and_then(Path::parent)
                .ok_or_else(invalid)?;
            same(base, &login_base(parent)?)?;
        }
        let state = State::read(&self.settings, &self.id)?;
        let binding = state.binding()?;
        require(binding.ready && self.path == state.path(binding))?;
        let (dir, marker) = state.verify(binding, &binding.generation.to_string())?;
        same(&dir, &self.directory)?;
        same(&marker, &self.marker)?;
        Ok(state)
    }
}

impl Settings {
    /// Local login helper only. Issue or recover an active reservation's
    /// home, exclusively. Does not run the CLI or read login material.
    pub fn prepare_codex_shadow_home(&self, id: &str) -> Result<CodexShadowHome, Value> {
        acquire(self.path(), id, true).map_err(|_| conflict())
    }

    /// For probes and turns. Only opens a completed, active home. A missing
    /// or busy home must never cause a retry against the default account.
    /// Opening the home does not verify a login. Call
    /// [`CodexShadowHome::confirm_account`] with the current CLI identity
    /// before publishing probe results or starting any turn, including on
    /// reconnect. Keep the handle until the child has exited.
    pub fn open_codex_shadow_home(&self, id: &str) -> Result<CodexShadowHome, Value> {
        acquire(self.path(), id, false).map_err(|_| conflict())
    }
}

fn acquire(settings: &Path, id: &str, prepare: bool) -> io::Result<CodexShadowHome> {
    let mut state = State::read(settings, id)?;
    if prepare {
        if state.rows[state.index].home.is_none() {
            state.stage()?;
        }
        if !state.binding()?.ready {
            state.finish()?;
        }
        state.registration()?;
    }
    let binding = state.binding()?;
    require(binding.ready)?;
    let (directory, marker) = state.verify(binding, &binding.generation.to_string())?;
    // Never wait for a running helper or a turn while holding the ledger.
    let marker = if prepare {
        FileLock::exclusive(marker)?
    } else {
        FileLock::shared(marker)?
    };
    let handle = CodexShadowHome {
        settings: settings.to_owned(),
        id: id.to_owned(),
        path: state.path(binding),
        directory,
        marker,
        login_base: None,
    };
    let (dir, file) = state.verify(binding, &binding.generation.to_string())?;
    same(&dir, &handle.directory)?;
    same(&file, &handle.marker)?;
    Ok(handle)
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn require(ok: bool) -> io::Result<()> {
    if ok { Ok(()) } else { Err(invalid()) }
}

fn same(a: &File, b: &File) -> io::Result<()> {
    let a = a.metadata()?;
    let b = b.metadata()?;
    require((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

fn owned(file: &File, private: bool) -> io::Result<()> {
    let m = file.metadata()?;
    let forbidden = if private { 0o077 } else { 0o022 };
    require(m.uid() == rustix::process::geteuid().as_raw() && m.mode() & forbidden == 0)
}

// Walk from / without following aliases, including intermediate links.
fn login_base(path: &Path) -> io::Result<File> {
    use std::path::Component;
    let mut parts = path.components();
    require(parts.next() == Some(Component::RootDir) && path.parent().is_some())?;
    let mut current = File::open("/")?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        current = open_directory(&current, name)?;
    }
    owned(&current, false)?;
    Ok(current)
}

fn open_directory(parent: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    Ok(File::from(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}

fn directory(parent: &File, name: &str) -> io::Result<File> {
    let dir = open_directory(parent, name.as_ref())?;
    owned(&dir, true)?;
    Ok(dir)
}

fn marker(dir: &File) -> io::Result<File> {
    let file = File::from(openat(
        dir,
        MARKER,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    owned(&file, true)?;
    let m = file.metadata()?;
    require(m.is_file() && m.nlink() == 1 && m.len() == 16)?;
    Ok(file)
}

struct State {
    settings: PathBuf,
    root: File,
    ledger: FileLock,
    rows: Vec<Row>,
    index: usize,
}

impl State {
    fn read(settings: &Path, id: &str) -> io::Result<Self> {
        require(reserved(id))?;
        let parent = settings.parent().ok_or_else(invalid)?;
        require(fs::symlink_metadata(parent)?.is_dir())?;
        let base = parent.canonicalize()?;
        let root = File::open(&base)?;
        owned(&root, false)?;
        let settings = base.join(settings.file_name().ok_or_else(invalid)?);
        let ledger = ledger::lock(&settings, false)?;
        let rows = ledger::read(&ledger)?;
        let index = rows
            .iter()
            .position(|r| r.id == id && r.name.is_some())
            .ok_or_else(invalid)?;
        Ok(Self {
            settings,
            root,
            ledger,
            rows,
            index,
        })
    }

    fn binding(&self) -> io::Result<&Binding> {
        self.rows[self.index].home.as_ref().ok_or_else(invalid)
    }

    fn path(&self, b: &Binding) -> PathBuf {
        self.settings
            .with_file_name(HOMES)
            .join(b.generation.to_string())
    }

    fn record(&mut self, b: Binding) -> io::Result<()> {
        self.rows[self.index].home = Some(b);
        ledger::save(&self.settings, &self.rows, &self.ledger)
    }

    // Device numbers can change on reboot. Persist the canonical location,
    // inode numbers and a random marker. Compare dev+ino on live descriptors.
    fn identity(
        &self,
        b: &Binding,
        homes: &File,
        dir: &File,
        mut file: &File,
    ) -> io::Result<String> {
        let mut bytes = self.path(b).as_os_str().as_encoded_bytes().to_vec();
        bytes.extend(self.rows[self.index].id.as_bytes());
        for f in [&self.root, &self.ledger, homes, dir, file] {
            bytes.extend(f.metadata()?.ino().to_le_bytes());
        }
        let mut nonce = [0; 16];
        file.read_exact(&mut nonce)?;
        bytes.extend(nonce);
        Ok(sha256_hex(&bytes))
    }

    fn verify(&self, b: &Binding, name: &str) -> io::Result<(File, File)> {
        let homes = directory(&self.root, HOMES)?;
        let dir = directory(&homes, name)?;
        let file = marker(&dir)?;
        require(self.identity(b, &homes, &dir, &file)? == b.identity)?;
        Ok((dir, file))
    }

    fn stage(&mut self) -> io::Result<()> {
        match mkdirat(&self.root, HOMES, Mode::RWXU) {
            Ok(()) => self.root.sync_all()?,
            Err(rustix::io::Errno::EXIST) => (),
            Err(e) => return Err(e.into()),
        }
        let homes = directory(&self.root, HOMES)?;
        let mut b = Binding {
            generation: Uuid::new_v4(),
            identity: String::new(),
            ready: false,
        };
        let name = format!(".pending-{}", b.generation);
        mkdirat(&homes, &name, Mode::RWXU)?;
        let dir = directory(&homes, &name)?;
        let mut file = File::from(openat(
            &dir,
            MARKER,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        file.write_all(Uuid::new_v4().as_bytes())?;
        file.sync_all()?;
        dir.sync_all()?;
        homes.sync_all()?;
        b.identity = self.identity(&b, &homes, &dir, &marker(&dir)?)?;
        self.issue_registration(&b)?;
        self.record(b)
    }

    fn finish(&mut self) -> io::Result<()> {
        require(self.registration()?.is_none())?;
        let mut b = self.binding()?.clone();
        let homes = directory(&self.root, HOMES)?;
        let pending = format!(".pending-{}", b.generation);
        let name = b.generation.to_string();
        // Only absence of the staging directory itself indicates the rename
        // might have completed. Never ignore a missing or invalid marker.
        match directory(&homes, &pending) {
            Ok(_) => {
                self.verify(&b, &pending)?;
                renameat_with(&homes, &pending, &homes, &name, RenameFlags::NOREPLACE)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        homes.sync_all()?;
        self.verify(&b, &name)?;
        b.ready = true;
        self.record(b)
    }
}

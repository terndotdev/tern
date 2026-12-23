//! A reservation starts without a home. Only the local login helper may issue
//! one. Publish a random directory name after recording its identity so an
//! interrupted rename is recoverable without adopting an existing home.
//!
//! Older readers reject the whole ledger once a binding exists. They can
//! still update ordinary settings, but cannot list or mutate reservations.
//! Moving or restoring the server tree may invalidate bindings. Never rebuild
//! a missing bound directory at the same path, even when it looks empty.

use super::files::{Folder, invalid, require};
use super::ledger::Ledger;
use super::{Row, Settings, conflict, ledger, reserved, sha256_hex};
use crate::file_lock::FileLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use tern_server_paths::access;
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
    directory: Folder,
    marker: File,
    _lock: FileLock,
    login_base: Option<Folder>,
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
        same_file(&marker, &self.marker)?;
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
    let to_lock = directory.to_lock(MARKER, &marker)?;
    let lock = if prepare {
        FileLock::exclusive(to_lock)?
    } else {
        FileLock::shared(to_lock)?
    };
    let handle = CodexShadowHome {
        settings: settings.to_owned(),
        id: id.to_owned(),
        path: state.path(binding),
        directory,
        marker,
        _lock: lock,
        login_base: None,
    };
    let (dir, file) = state.verify(binding, &binding.generation.to_string())?;
    same(&dir, &handle.directory)?;
    same_file(&file, &handle.marker)?;
    Ok(handle)
}

fn same(a: &Folder, b: &Folder) -> io::Result<()> {
    require(a.identity()? == b.identity()?)
}

fn same_file(a: &File, b: &File) -> io::Result<()> {
    require(access::identity(a)? == access::identity(b)?)
}

fn login_base(path: &Path) -> io::Result<Folder> {
    let base = Folder::from_root(path)?;
    base.require_users_own()?;
    Ok(base)
}

fn marker(dir: &Folder) -> io::Result<File> {
    let file = dir.private_file(MARKER)?;
    require(file.metadata()?.len() == 16)?;
    Ok(file)
}

struct State {
    settings: PathBuf,
    root: Folder,
    ledger: Ledger,
    rows: Vec<Row>,
    index: usize,
}

impl State {
    fn read(settings: &Path, id: &str) -> io::Result<Self> {
        require(reserved(id))?;
        let parent = settings.parent().ok_or_else(invalid)?;
        require(fs::symlink_metadata(parent)?.is_dir())?;
        let base = tern_server_paths::canonicalize(parent)?;
        let root = Folder::open(&base)?;
        root.require_users_own()?;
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
        homes: &Folder,
        dir: &Folder,
        mut file: &File,
    ) -> io::Result<String> {
        let mut bytes = self.path(b).as_os_str().as_encoded_bytes().to_vec();
        bytes.extend(self.rows[self.index].id.as_bytes());
        let folders = [&self.root, &*self.ledger, homes, dir].map(Folder::identity);
        for identity in folders.into_iter().chain([access::identity(file)]) {
            let number = identity?.number;
            // Every inode number fits in eight bytes, as homes made before Windows have it.
            match u64::try_from(number) {
                Ok(number) => bytes.extend(number.to_le_bytes()),
                Err(_) => bytes.extend(number.to_le_bytes()),
            }
        }
        let mut nonce = [0; 16];
        file.read_exact(&mut nonce)?;
        bytes.extend(nonce);
        Ok(sha256_hex(&bytes))
    }

    fn verify(&self, b: &Binding, name: &str) -> io::Result<(Folder, File)> {
        let homes = self.root.private_folder(HOMES)?;
        let dir = homes.private_folder(name)?;
        let file = marker(&dir)?;
        require(self.identity(b, &homes, &dir, &file)? == b.identity)?;
        Ok((dir, file))
    }

    fn stage(&mut self) -> io::Result<()> {
        match self.root.make_folder(HOMES) {
            Ok(()) => self.root.sync()?,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let homes = self.root.private_folder(HOMES)?;
        let mut b = Binding {
            generation: Uuid::new_v4(),
            identity: String::new(),
            ready: false,
        };
        let name = format!(".pending-{}", b.generation);
        homes.make_folder(&name)?;
        let dir = homes.private_folder(&name)?;
        dir.create(MARKER, Uuid::new_v4().as_bytes())?;
        dir.sync()?;
        homes.sync()?;
        b.identity = self.identity(&b, &homes, &dir, &marker(&dir)?)?;
        self.issue_registration(&b)?;
        self.record(b)
    }

    fn finish(&mut self) -> io::Result<()> {
        require(self.registration()?.is_none())?;
        let mut b = self.binding()?.clone();
        let homes = self.root.private_folder(HOMES)?;
        let pending = format!(".pending-{}", b.generation);
        let name = b.generation.to_string();
        // Only absence of the staging directory itself indicates the rename
        // might have completed. Never ignore a missing or invalid marker.
        // Windows renames no folder that something is open in, so nothing stays open here.
        match homes.private_folder(&pending).map(drop) {
            Ok(()) => {
                self.verify(&b, &pending).map(drop)?;
                homes.rename_folder(&pending, &name)?;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        homes.sync()?;
        self.verify(&b, &name)?;
        b.ready = true;
        self.record(b)
    }
}

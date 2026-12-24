//! Puts an import in place when the server starts, before anything else opens its files. What is
//! there moves to a backup folder first, and moves back when a step fails, when the database
//! does not open, or when tern stopped in the middle: a plan on disk says how far it came.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tern_protocol::backup::{BackupLastImport, BackupOutcome};
use tern_server_paths::{access, when_free};
use tern_server_store::db::{Database, OpenError};

use crate::{Failure, chats, disk, now};

const PLAN: &str = "import-pending.json";
const LAST: &str = "last-import.json";
/// Where files are read into and made ready, in the server's folder.
pub const IMPORTS: &str = "imports";
/// Where what was here before each import is kept.
pub const BACKUPS: &str = "backups";
/// How long an import waits for another program to let go of a file: the server that ran before
/// may still be ending, and a virus scanner reads what was just written.
const WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    /// Nothing was touched yet.
    Ready,
    /// Any of the moves may have been made.
    Applying,
    /// All of them were.
    Applied,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    import_id: String,
    backup: PathBuf,
    phase: Phase,
    /// The database made ready, which takes over this computer's clients.
    database: Option<PathBuf>,
    moves: Vec<Move>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Move {
    /// What to put at `to`, or `None` to leave nothing there.
    from: Option<PathBuf>,
    to: PathBuf,
    /// Where what is at `to` goes.
    keep: PathBuf,
    /// Whether something was at `to` when the moves began.
    had: bool,
}

impl Plan {
    pub fn new(import_id: &str, backup: PathBuf) -> Self {
        Self {
            import_id: import_id.to_owned(),
            backup,
            phase: Phase::Ready,
            database: None,
            moves: Vec::new(),
        }
    }

    pub fn backup(&self) -> &Path {
        &self.backup
    }

    /// Puts `from`, or nothing, at `to`, and what is there at `name` in the backup folder.
    pub fn put(&mut self, from: Option<PathBuf>, to: PathBuf, name: &str) {
        let keep = self.backup.join(PathBuf::from_iter(name.split('/')));
        self.moves.push(Move {
            from,
            to,
            keep,
            had: false,
        });
    }

    pub fn put_database(&mut self, from: PathBuf, to: PathBuf, name: &str) {
        self.database = Some(from.clone());
        self.put(Some(from), to, name);
    }

    /// Has the next start of the server on `base` carry this out.
    pub fn stage(&self, base: &Path) -> Result<(), Failure> {
        self.save(base).map_err(disk(&base.join(PLAN)))
    }

    fn save(&self, base: &Path) -> io::Result<()> {
        write_whole(&base.join(PLAN), &serde_json::to_vec_pretty(self)?)
    }

    fn apply(&mut self, base: &Path) -> Result<(), Failure> {
        let database = self.database.as_ref().and_then(|ready| {
            let step = self
                .moves
                .iter()
                .find(|step| step.from.as_ref() == Some(ready))?;
            Some((ready, &step.to))
        });
        if let Some((ready, here)) = database.filter(|(_, here)| exists(here)) {
            // Moved while it is open, it would lose what is written last, and whoever closes it
            // would take the new one's write-ahead log away.
            chats::close(here, WAIT)?;
            chats::keep_access(ready, here)?;
        }
        // Only now, since closing the database took its write-ahead log away.
        for step in &mut self.moves {
            step.had = exists(&step.to);
        }
        access::make_private_all(&self.backup).map_err(disk(&self.backup))?;
        self.phase = Phase::Applying;
        self.stage(base)?;
        for step in &self.moves {
            if step.had {
                relocate(&step.to, &step.keep).map_err(disk(&step.to))?;
            }
            if let Some(from) = &step.from {
                relocate(from, &step.to).map_err(disk(&step.to))?;
            }
        }
        self.phase = Phase::Applied;
        self.stage(base)
    }

    /// Undoes the moves that were made and says why. Trying again after an error is safe.
    fn give_back(mut self, base: &Path, error: &str) -> io::Result<()> {
        if self.phase != Phase::Ready {
            self.phase = Phase::Applying;
            self.save(base)?;
            for step in self.moves.iter().rev() {
                // Without its copy in the backup folder, what is at `to` never moved.
                if step.had && !exists(&step.keep) {
                    continue;
                }
                remove(&step.to)?;
                if step.had {
                    relocate(&step.keep, &step.to)?;
                }
            }
        }
        tracing::error!(
            error,
            "the import was given up; everything is as it was before it"
        );
        self.end(base, Some(error.to_owned()))
    }

    fn end(self, base: &Path, error: Option<String>) -> io::Result<()> {
        let outcome = BackupOutcome {
            import_id: self.import_id,
            at: now(),
            backup: self.backup.display().to_string(),
            error,
        };
        write_whole(&base.join(LAST), &serde_json::to_vec_pretty(&outcome)?)?;
        remove(&base.join(PLAN))?;
        sweep(base);
        Ok(())
    }
}

/// Opens the server's database in `state`, putting a staged import in place first. The caller
/// holds the owner lock, and has opened nothing in `base` yet.
pub fn open(base: &Path, state: &Path) -> Result<Database, OpenError> {
    let stuck = |error: io::Error| {
        let message = format!("tern could not put back what an import replaced: {error}");
        OpenError::Io(base.join(PLAN), io::Error::new(error.kind(), message))
    };
    let Some(plan) = take_in(base).map_err(stuck)? else {
        return Database::open(state);
    };
    match Database::open(state) {
        Ok(database) => {
            // Every file is in place, so at worst the next start does this again.
            if let Err(error) = plan.end(base, None) {
                tracing::warn!(%error, "cannot note that the import ended");
            }
            Ok(database)
        }
        Err(error) => {
            plan.give_back(base, &error.to_string()).map_err(stuck)?;
            Database::open(state)
        }
    }
}

/// Puts the staged import in place, and gives it when it is.
fn take_in(base: &Path) -> io::Result<Option<Plan>> {
    let Some(mut plan) = staged(base)? else {
        sweep(base);
        return Ok(None);
    };
    match plan.phase {
        Phase::Ready => match plan.apply(base) {
            Ok(()) => Ok(Some(plan)),
            Err(failure) => plan.give_back(base, &failure.message).map(|()| None),
        },
        Phase::Applying => plan
            .give_back(base, "tern stopped before everything was in place")
            .map(|()| None),
        Phase::Applied => Ok(Some(plan)),
    }
}

fn staged(base: &Path) -> io::Result<Option<Plan>> {
    match fs::read(base.join(PLAN)) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Drops the plan of a staged import, whose files then lie idle.
pub fn unstage(base: &Path) -> Result<(), Failure> {
    let plan = base.join(PLAN);
    remove(&plan).map_err(disk(&plan))
}

/// Drops the staged import with everything that was read for it.
pub fn forget(base: &Path) -> Result<(), Failure> {
    unstage(base)?;
    let imports = base.join(IMPORTS);
    remove(&imports).map_err(disk(&imports))
}

pub fn last(base: &Path) -> BackupLastImport {
    let outcome = fs::read(base.join(LAST))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok());
    BackupLastImport { outcome }
}

/// Clears what an import that broke off left.
fn sweep(base: &Path) {
    if let Err(error) = remove(&base.join(IMPORTS)) {
        tracing::warn!(%error, "cannot clear an earlier import");
    }
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Removes a file or folder, if there is one.
pub fn remove(path: &Path) -> io::Result<()> {
    let removed = when_free(WAIT, || match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    });
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Moves a file or folder to where nothing is, making the folders above it. A file may go to
/// another disk, where it appears whole.
fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    let folder = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    match when_free(WAIT, || fs::rename(from, to)) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices && from.is_file() => {
            let mut copy = tempfile::NamedTempFile::new_in(folder)?;
            io::copy(&mut fs::File::open(from)?, &mut copy)?;
            copy.as_file()
                .set_permissions(from.metadata()?.permissions())?;
            copy.as_file().sync_all()?;
            copy.persist(to)?;
            remove(from)
        }
        moved => moved,
    }
}

fn write_whole(path: &Path, text: &[u8]) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(text)?;
    file.as_file().sync_all()?;
    let mut whole = Some(file);
    when_free(WAIT, || match whole.take().map(|file| file.persist(path)) {
        Some(Err(refused)) => {
            whole = Some(refused.file);
            Err(refused.error)
        }
        _ => Ok(()),
    })
}

//! Display metadata and duplicate detection for the managed personal Google file store.

use std::collections::{HashMap, hash_map::Entry};
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Value, json};

use super::sessions::Failure;
use super::settings::GOOGLE_TOKEN_FILES;
use super::{Core, lock};

const MAX_STORE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: SystemTime,
}

impl FileIdentity {
    fn read(metadata: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                created: metadata.created()?,
            })
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    identity: FileIdentity,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl FileVersion {
    fn read(metadata: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            identity: FileIdentity::read(metadata)?,
            size: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Account {
    email: String,
    profile: Vec<FileIdentity>,
    store: FileVersion,
}

impl Account {
    pub(super) fn shares_storage(&self, other: &Self) -> bool {
        self.profile.last() == other.profile.last() || self.store.identity == other.store.identity
    }
}

/// Check every managed path component and all Google store names before trusting the file.
fn scan(core: &Core) -> io::Result<(Vec<FileIdentity>, Option<Metadata>)> {
    let root = &core.host.state_dir;
    let directory = core.settings.profile.join("antigravity-acp");
    let relative = directory.strip_prefix(root).map_err(io::Error::other)?;
    let mut current = root.clone();
    let mut profile = Vec::new();
    for part in relative {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() => profile.push(FileIdentity::read(&metadata)?),
            Ok(_) => return Err(io::Error::other("Invalid managed profile directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((vec![], None)),
            Err(error) => return Err(error),
        }
    }
    let mut store = None;
    for (index, name) in GOOGLE_TOKEN_FILES.iter().enumerate() {
        match fs::symlink_metadata(directory.join(name)) {
            Ok(metadata) if metadata.is_file() && index == 0 => store = Some(metadata),
            Ok(_) => return Err(io::Error::other("Unexpected Google credential store")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok((profile, store))
}

/// A fresh login must begin with a real, empty profile and leave that same profile in place.
pub(super) struct EmptyProfile(Vec<FileIdentity>);

impl EmptyProfile {
    pub(super) fn read(core: &Core) -> Option<Self> {
        let (profile, store) = scan(core).ok()?;
        (!profile.is_empty() && store.is_none()).then_some(Self(profile))
    }

    pub(super) fn contains(&self, account: &Account) -> bool {
        self.0 == account.profile
    }
}

fn read(core: &Core) -> io::Result<Option<Account>> {
    let (profile, store) = scan(core)?;
    let Some(metadata) = store else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Ok(None);
        }
    }
    let store = FileVersion::read(&metadata)?;
    if store.size > MAX_STORE_BYTES {
        return Ok(None);
    }
    let file = open_store(
        &core
            .settings
            .profile
            .join("antigravity-acp")
            .join(GOOGLE_TOKEN_FILES[0]),
    )?;
    let opened = file.metadata()?;
    if !opened.is_file() || store != FileVersion::read(&opened)? {
        return Ok(None);
    }
    let mut raw = String::new();
    file.take(MAX_STORE_BYTES + 1).read_to_string(&mut raw)?;
    let (after, store_after) = scan(core)?;
    let Some(metadata) = store_after else {
        return Ok(None);
    };
    if profile != after || store != FileVersion::read(&metadata)? || raw.len() as u64 != store.size
    {
        return Ok(None);
    }
    let Some(email) = super::probe::parse_stored_token(&raw).and_then(|auth| auth.email) else {
        return Ok(None);
    };
    let Some((local, domain)) = email.split_once('@') else {
        return Ok(None);
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || email
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Ok(None);
    }
    Ok(Some(Account {
        email,
        profile,
        store,
    }))
}

pub(super) fn account(core: &Core) -> Option<Account> {
    if !core.settings.managed_google() {
        return None;
    }
    read(core).ok().flatten()
}

#[cfg(unix)]
fn open_store(path: &Path) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    // A file swapped for a FIFO or symlink between observation and open must not block or
    // expose another file.
    open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(fs::File::from)
    .map_err(Into::into)
}

#[cfg(not(unix))]
fn open_store(path: &Path) -> io::Result<fs::File> {
    fs::File::open(path)
}

pub(super) struct SessionIdentity {
    account: Account,
    tier: Option<String>,
}

pub(super) fn session(
    core: &Core,
    setup: &Value,
    before: Option<&Account>,
) -> Option<SessionIdentity> {
    let before = before?;
    let account = account(core)?;
    if &account != before {
        return None;
    }
    let tier = setup
        .pointer("/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(SessionIdentity { account, tier })
}

pub(super) fn stamp(core: &Core, draft: &mut Value) {
    let status = draft["auth"]["status"].as_str();
    if !core.settings.managed_google() || status == Some("unauthenticated") {
        return;
    }
    let authenticated = status == Some("authenticated");
    if let Some(auth) = draft["auth"].as_object_mut() {
        auth.shift_remove("label");
        if let Some(account) = account(core) {
            let observed = lock(&core.google_identity);
            let session = observed
                .as_ref()
                .filter(|session| session.account == account);
            if !authenticated || session.is_some() {
                auth.insert("email".into(), json!(account.email));
            }
            if let Some(tier) = session.and_then(|session| session.tier.as_deref()) {
                auth.insert("label".into(), json!(tier));
            }
        }
    }
}

/// Serialize duplicate decisions with sign-out and instance registration. Code logins can
/// overlap, but a store first seen during a pending login cannot win the duplicate decision.
#[derive(Default)]
pub(super) struct Logins {
    pub(super) complete: tokio::sync::Mutex<()>,
    pending: std::sync::Mutex<HashMap<PathBuf, Option<Account>>>,
}

pub(super) struct Pending<'a> {
    logins: &'a Logins,
    profile: &'a Path,
}

pub(super) struct DuplicateAccount {
    pub(super) core: Arc<Core>,
    pub(super) account: Option<Account>,
    pub(super) settled: bool,
}

impl DuplicateAccount {
    /// Existing instances have no managed file. Use the last status supplied by
    /// the normal local probe, without opening the user's profile or keyring.
    pub(super) fn unchanged(&self, current: &Account) -> bool {
        match &self.account {
            Some(previous) => {
                !current.shares_storage(previous) && account(&self.core).as_ref() == Some(previous)
            }
            None => local_matches(&self.core, current),
        }
    }
}

fn local_matches(core: &Core, current: &Account) -> bool {
    if core.managed() {
        return false;
    }
    let auth = lock(&core.local_auth);
    auth.authenticated
        && auth
            .email
            .as_ref()
            .is_some_and(|email| email.eq_ignore_ascii_case(&current.email))
}

impl Logins {
    pub(super) fn begin<'a>(&'a self, core: &'a Core) -> Result<Pending<'a>, Failure> {
        let profile = core.settings.profile.as_path();
        match lock(&self.pending).entry(profile.to_path_buf()) {
            Entry::Occupied(_) => {
                return Err(Failure::setup(
                    "start",
                    "Google sign-in is already using this profile. Try again.",
                ));
            }
            Entry::Vacant(entry) => {
                entry.insert(account(core));
            }
        }
        Ok(Pending {
            logins: self,
            profile,
        })
    }

    pub(super) fn duplicate(&self, core: &Core, current: &Account) -> Option<DuplicateAccount> {
        let pending = lock(&self.pending);
        let mut candidates: Vec<_> = lock(&core.shared.cores)
            .values()
            .filter_map(std::sync::Weak::upgrade)
            .filter(|other| other.id != core.id)
            .collect();
        candidates.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        candidates.into_iter().find_map(|other| {
            if local_matches(&other, current) {
                return Some(DuplicateAccount {
                    core: other,
                    account: None,
                    settled: true,
                });
            }
            let previous = account(&other)?;
            let in_progress = pending.get(&other.settings.profile);
            if in_progress.is_some_and(|before| before.as_ref() != Some(&previous))
                || !previous.email.eq_ignore_ascii_case(&current.email)
            {
                return None;
            }
            Some(DuplicateAccount {
                core: other,
                account: Some(previous),
                settled: in_progress.is_none(),
            })
        })
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        lock(&self.logins.pending).remove(self.profile);
    }
}
